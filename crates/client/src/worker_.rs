//! 后台连接线程：compio 运行时、认证、房间/频道操作与每文字频道 Pull/Push。
//!
//! 线程模型：
//!
//! 1. [`worker_main_`] 在独立 `std::thread` 上构建 compio `current_thread` 运行时；
//! 2. 在运行时上下文内取 `abs_art_facade::default_rt_()` 与它的本地作用域，驱动
//!    [`worker_async_`]；
//! 3. 主循环从 `mpmc_chan` 命令队列收 UI 操作，顺序执行认证/房间/频道请求；
//! 4. 被监听的文字频道各有两条本地任务：一条读 `Pull` 事件流，一条写 `Push` 发送流。
//!
//! UI 侧只接触可跨线程的 `mpmc-chan` 句柄；`!Send` 的 typed flux 与客户端对象都留在
//! 本线程上。
//!
//! # `worker_`: background connection worker
//!
//! A dedicated thread runs a compio runtime. The worker handles commands from an
//! `mpmc-chan` queue and spawns one Pull reader task plus one Push writer task for the
//! currently watched text channel.

use core::borrow::Borrow;
use std::{sync::Arc, time::Duration};

use abs_art_facade::{self, TrJoinHandle, TrLocalScope, TrTime, default_rt_};
use abs_async_iter::{TrAsyncIterator, TrFlux};
use abs_cancel::{NonCancellableToken, TrMayCancel};
use abs_mm::CoreAlloc;
use abs_mptp::spec::access_method::AccessMethod;
use buffex_compio_adapt::{BuffRead, BuffWrite, DefaultAllocConfig};
use cantok_rs::CancellationSource;
use compio::net::TcpStream;
use im_protocol::{
    Ack, AuthService, AuthSvc, ChannelEvent, ChannelKind, ChannelPost, CreateChannel, CreateRoom,
    JoinRoom, K_JOIN_ROOM_LOCATION, K_LOGOUT_LOCATION, K_ROOMS_LOCATION, RoomInfo, RoomList,
    SessionInfo, channel_events_info, channel_events_location, channel_messages_info,
    channel_messages_location, room_channels_location, room_leave_location, validate_message_text,
};
use mm_ptr::Shared;
use mpmc_chan::RecvError;
use mptp_smux::client::{MptpClient, RequestSuffixStream, config::ChannelRx};
use rpc_core_v1::client::{
    PluggableMptpClient, TrRpcClientExt, call_endpoint_no_body_with_headers_async,
    call_endpoint_with_owned_location_async, open_pull_async, open_push_async,
};
use rpc_core_v1::{
    messaging::RpcResult,
    stream::{StreamError, TypedJustFlux, TypedSlotFlux},
    x_deps::mptp_wire::RequestPrefix,
};
use smux_core::{
    connection::{DefaultConnCfg, MuxConnection},
    flow_ctrl::DefaultPolicy,
    handshake::{
        agent::{AcceptAllEntries, HandshakeAgent},
        opts::BasicOpts,
    },
    metrics::NoMetrics,
};

use crate::{
    ClientBump,
    event_::ClientEvent,
    proxy_::{Socks5Proxy, StartOptions},
    queue_::{CommandReceiver, EventSender, OutboundReceiver, OutboundSender, outbound_channel_},
    socks5_::connect_through_socks5_,
    token_::{ImPlugins, TokenHandle, plugins_},
};

/// 传输环容量（与 `rpc_core_v1` 端到端测试保持一致）。
const K_RING_CAP: usize = 64usize * 1024usize;

/// 建连超时：避免目标不可达时后台线程无限挂起。
const K_CONNECT_TIMEOUT: Duration = Duration::from_secs(10u64);

/// smux 握手超时。
const K_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10u64);

/// 打开 Pull / Push 流与一次 unary 调用的等待上限。
const K_OPEN_TIMEOUT: Duration = Duration::from_secs(10u64);

/// 客户端发送半边类型。
type ClientTx = BuffWrite<TcpStream>;

/// 客户端接收半边类型。
type ClientRx = BuffRead<TcpStream>;

/// smux 连接配置。
type ImConnCfg =
    DefaultConnCfg<ClientTx, ClientRx, NoMetrics, DefaultPolicy, abs_art_facade::Runtime>;

/// 一条 smux 连接。
type ImConn = MuxConnection<ImConnCfg>;

/// 客户端配置。
type ImClientConfig = rpc_core_v1::ClientConfig<ImConn>;

/// 标准 MPTP 客户端：低层 [`MptpClient`] 加上 token 凭据插件。
type ImClient = PluggableMptpClient<ImClientConfig, ImPlugins, ClientBump>;

/// 一个文字频道的 Pull 事件流类型。
type PullFlux = TypedJustFlux<'static, ChannelRx<ImClientConfig>, ChannelEvent<ClientBump>>;

/// 一个文字频道的 Push 发送流类型。
type PushFlux = TypedSlotFlux<
    'static,
    RequestSuffixStream<ImClientConfig, RequestPrefix<ClientBump>, ClientBump>,
    ChannelPost<ClientBump>,
>;

/// 取客户端的 decode arena 句柄。
fn client_bump_(client_: &ImClient) -> ClientBump {
    <ImClient as Borrow<ClientBump>>::borrow(client_).clone()
}

/// 后台连接线程从 UI 收到的命令。
pub(crate) enum Command {
    /// 注册并自动登录。
    Register {
        /// 用户名。
        username_: String,
        /// 密码。
        password_: String,
    },

    /// 登录。
    Login {
        /// 用户名。
        username_: String,
        /// 密码。
        password_: String,
    },

    /// 注销（撤销当前用户的全部会话）。
    Logout,

    /// 刷新房间列表。
    ListRooms,

    /// 创建房间。
    CreateRoom {
        /// 房间名。
        name_: String,
    },

    /// 加入房间。
    JoinRoom {
        /// 房间标识。
        room_id_: u64,
    },

    /// 离开房间。
    LeaveRoom {
        /// 房间标识。
        room_id_: u64,
    },

    /// 创建频道。
    CreateChannel {
        /// 房间标识。
        room_id_: u64,
        /// 频道名。
        name_: String,
        /// 频道种类。
        kind_: ChannelKind,
    },

    /// 监听一个文字频道。
    WatchChannel {
        /// 房间标识。
        room_id_: u64,
        /// 频道标识。
        channel_id_: u64,
    },

    /// 取消监听当前文字频道。
    UnwatchChannel,

    /// 向当前监听的频道发送消息。
    SendMessage {
        /// 消息正文。
        text_: String,
    },

    /// UI 释放连接时发出：收尾退出。
    Shutdown,
}

/// 当前正在监听的一个文字频道。
struct Watched_ {
    /// 房间标识。
    room_id_: u64,

    /// 频道标识。
    channel_id_: u64,

    /// 该频道 Push 任务的待发送文本发送端。
    send_tx_: OutboundSender,

    /// 该频道 Pull 任务的取消源。
    cancel_: Arc<CancellationSource>,
}

/// 停止当前监听的频道：关闭发送队列并取消 Pull 读取。
fn stop_watched_(watched_: &mut Option<Watched_>) {
    if let Some(watched_) = watched_.take() {
        watched_.send_tx_.close();
        watched_.cancel_.cancel();
    }
}

/// 后台连接线程入口：构建 compio 运行时并驱动异步 worker 直到结束。
pub(crate) fn worker_main_(
    server: String,
    options: StartOptions,
    command_rx: CommandReceiver,
    event_tx: EventSender,
) {
    let runtime_ = match compio::runtime::Runtime::new() {
        Ok(runtime_) => runtime_,
        Err(error_) => {
            let _ = event_tx.try_send(ClientEvent::Error(format!(
                "构建 compio 运行时失败：{error_}"
            )));
            let _ = event_tx.try_send(ClientEvent::Disconnected);
            return;
        }
    };
    runtime_.block_on(async move {
        let runtime_value_ = default_rt_();
        let scope_ = runtime_value_.local_scope();
        scope_
            .run_until(worker_async_(server, options, command_rx, event_tx))
            .await;
    });
}

/// 发送一条事件；事件接收端已关闭时返回 `false`。
async fn send_event_(sender_: &EventSender, event_: ClientEvent) -> bool {
    sender_.send_async(event_).await.is_ok()
}

/// 异步 worker：建连 → 处理命令 → 收尾。
async fn worker_async_(
    server_: String,
    options_: StartOptions,
    command_rx_: CommandReceiver,
    event_tx_: EventSender,
) {
    let token_handle_ = TokenHandle::new_();
    let client_ = match connect_(&server_, options_.proxy(), token_handle_.clone()).await {
        Ok(client_) => client_,
        Err(detail_) => {
            let _ = send_event_(&event_tx_, ClientEvent::Error(detail_)).await;
            let _ = send_event_(&event_tx_, ClientEvent::Disconnected).await;
            return;
        }
    };
    if !send_event_(&event_tx_, ClientEvent::Connected).await {
        let _ = send_event_(&event_tx_, ClientEvent::Disconnected).await;
        return;
    }

    let proxy_ = client_.call::<AuthSvc>();
    let mut watched_: Option<Watched_> = None;

    'commands: loop {
        if event_tx_.is_closed() {
            break 'commands;
        }
        let command_ = match command_rx_.recv_async().await {
            Ok(command_) => command_,
            Err(_) => break 'commands,
        };
        match command_ {
            Command::Register {
                username_,
                password_,
            } => {
                let result_ = proxy_
                    .register(username_.clone(), password_.clone())
                    .may_cancel_with(NonCancellableToken::new())
                    .await;
                match result_ {
                    Ok(session_) => {
                        handle_session_(
                            &client_,
                            &token_handle_,
                            &event_tx_,
                            &mut watched_,
                            session_,
                        )
                        .await;
                    }
                    Err(error_) => {
                        if !send_event_(
                            &event_tx_,
                            ClientEvent::Error(format!("注册失败：{error_}")),
                        )
                        .await
                        {
                            break 'commands;
                        }
                    }
                }
            }
            Command::Login {
                username_,
                password_,
            } => {
                let result_ = proxy_
                    .login(username_.clone(), password_.clone())
                    .may_cancel_with(NonCancellableToken::new())
                    .await;
                match result_ {
                    Ok(session_) => {
                        handle_session_(
                            &client_,
                            &token_handle_,
                            &event_tx_,
                            &mut watched_,
                            session_,
                        )
                        .await;
                    }
                    Err(error_) => {
                        if !send_event_(
                            &event_tx_,
                            ClientEvent::Error(format!("登录失败：{error_}")),
                        )
                        .await
                        {
                            break 'commands;
                        }
                    }
                }
            }
            Command::Logout => {
                let location_ = K_LOGOUT_LOCATION.to_string();
                let bump_ = client_bump_(&client_);
                let result_ = call_endpoint_with_owned_location_async::<
                    ImClientConfig,
                    ImPlugins,
                    ClientBump,
                    ClientBump,
                    (),
                    Ack<ClientBump>,
                >(&client_, AccessMethod::Post, location_, (), bump_)
                .may_cancel_with(NonCancellableToken::new());
                match with_timeout_(async move { result_.await }, "注销").await {
                    Ok(_ack_) => {
                        stop_watched_(&mut watched_);
                        token_handle_.set_token_(None);
                        if !send_event_(&event_tx_, ClientEvent::LoggedOut).await
                            || !send_event_(&event_tx_, ClientEvent::RoomsUpdated(Vec::new())).await
                        {
                            break 'commands;
                        }
                    }
                    Err(detail_) => {
                        if !send_event_(&event_tx_, ClientEvent::Error(detail_)).await {
                            break 'commands;
                        }
                    }
                }
            }
            Command::ListRooms => {
                if !refresh_rooms_(&client_, &event_tx_).await {
                    break 'commands;
                }
            }
            Command::CreateRoom { name_ } => {
                let location_ = K_ROOMS_LOCATION.to_string();
                let bump_ = client_bump_(&client_);
                let body_ = CreateRoom {
                    name: abs_str::String::from_str_in(&name_, bump_.clone()),
                };
                let result_ =
                    call_endpoint_with_owned_location_async::<
                        ImClientConfig,
                        ImPlugins,
                        ClientBump,
                        ClientBump,
                        CreateRoom<ClientBump>,
                        RoomInfo<ClientBump>,
                    >(&client_, AccessMethod::Post, location_, body_, bump_)
                    .may_cancel_with(NonCancellableToken::new());
                match with_timeout_(async move { result_.await }, "创建房间").await {
                    Ok(_room_) => {
                        if !refresh_rooms_(&client_, &event_tx_).await {
                            break 'commands;
                        }
                    }
                    Err(detail_) => {
                        if !send_event_(&event_tx_, ClientEvent::Error(detail_)).await {
                            break 'commands;
                        }
                    }
                }
            }
            Command::JoinRoom { room_id_ } => {
                let location_ = K_JOIN_ROOM_LOCATION.to_string();
                let bump_ = client_bump_(&client_);
                let body_ = JoinRoom {
                    room_id: room_id_,
                    _alloc: core::marker::PhantomData,
                };
                let result_ =
                    call_endpoint_with_owned_location_async::<
                        ImClientConfig,
                        ImPlugins,
                        ClientBump,
                        ClientBump,
                        JoinRoom<ClientBump>,
                        RoomInfo<ClientBump>,
                    >(&client_, AccessMethod::Post, location_, body_, bump_)
                    .may_cancel_with(NonCancellableToken::new());
                match with_timeout_(async move { result_.await }, "加入房间").await {
                    Ok(_room_) => {
                        if !refresh_rooms_(&client_, &event_tx_).await {
                            break 'commands;
                        }
                    }
                    Err(detail_) => {
                        if !send_event_(&event_tx_, ClientEvent::Error(detail_)).await {
                            break 'commands;
                        }
                    }
                }
            }
            Command::LeaveRoom { room_id_ } => {
                if watched_
                    .as_ref()
                    .is_some_and(|watched_| watched_.room_id_ == room_id_)
                {
                    stop_watched_(&mut watched_);
                }
                let location_ = room_leave_location(room_id_);
                let result_ = call_endpoint_no_body_with_headers_async::<_, _, _, _>(
                    &client_,
                    AccessMethod::Drop,
                    location_,
                    (),
                    None,
                )
                .may_cancel_with(NonCancellableToken::new());
                let result_ = match with_timeout_(async move { result_.await }, "离开房间").await
                {
                    Ok(_ack_) => Ok(()),
                    Err(detail_) => Err(detail_),
                };
                match result_ {
                    Ok(()) => {
                        if !refresh_rooms_(&client_, &event_tx_).await {
                            break 'commands;
                        }
                    }
                    Err(detail_) => {
                        if !send_event_(&event_tx_, ClientEvent::Error(detail_)).await {
                            break 'commands;
                        }
                    }
                }
            }
            Command::CreateChannel {
                room_id_,
                name_,
                kind_,
            } => {
                let location_ = room_channels_location(room_id_);
                let bump_ = client_bump_(&client_);
                let body_ = CreateChannel {
                    name: abs_str::String::from_str_in(&name_, bump_.clone()),
                    kind: kind_,
                };
                let result_ =
                    call_endpoint_with_owned_location_async::<
                        ImClientConfig,
                        ImPlugins,
                        ClientBump,
                        ClientBump,
                        CreateChannel<ClientBump>,
                        im_protocol::ChannelInfo<ClientBump>,
                    >(&client_, AccessMethod::Post, location_, body_, bump_)
                    .may_cancel_with(NonCancellableToken::new());
                match with_timeout_(async move { result_.await }, "创建频道").await {
                    Ok(_channel_) => {
                        if !refresh_rooms_(&client_, &event_tx_).await {
                            break 'commands;
                        }
                    }
                    Err(detail_) => {
                        if !send_event_(&event_tx_, ClientEvent::Error(detail_)).await {
                            break 'commands;
                        }
                    }
                }
            }
            Command::WatchChannel {
                room_id_,
                channel_id_,
            } => {
                if watched_.as_ref().is_some_and(|watched_| {
                    watched_.room_id_ == room_id_ && watched_.channel_id_ == channel_id_
                }) {
                    continue;
                }
                stop_watched_(&mut watched_);
                match watch_channel_(&client_, &event_tx_, room_id_, channel_id_).await {
                    Ok(watched_new_) => {
                        watched_ = Some(watched_new_);
                        if !send_event_(
                            &event_tx_,
                            ClientEvent::ChannelSubscribed {
                                room_id: room_id_,
                                channel_id: channel_id_,
                            },
                        )
                        .await
                        {
                            break 'commands;
                        }
                    }
                    Err(detail_) => {
                        if !send_event_(&event_tx_, ClientEvent::Error(detail_)).await {
                            break 'commands;
                        }
                    }
                }
            }
            Command::UnwatchChannel => {
                stop_watched_(&mut watched_);
            }
            Command::SendMessage { text_ } => {
                if let Err(message_) = validate_message_text(&text_) {
                    if !send_event_(&event_tx_, ClientEvent::Error(message_.to_string())).await {
                        break 'commands;
                    }
                    continue;
                }
                match &watched_ {
                    Some(watched_) => {
                        if watched_.send_tx_.send_async(text_).await.is_err()
                            && !send_event_(
                                &event_tx_,
                                ClientEvent::Error("发送失败：频道发送队列已关闭".to_string()),
                            )
                            .await
                        {
                            break 'commands;
                        }
                    }
                    None => {
                        if !send_event_(
                            &event_tx_,
                            ClientEvent::Error("发送失败：尚未选择文字频道".to_string()),
                        )
                        .await
                        {
                            break 'commands;
                        }
                    }
                }
            }
            Command::Shutdown => break 'commands,
        }
    }

    stop_watched_(&mut watched_);
    drop(proxy_);
    drop(client_);
    let _ = send_event_(&event_tx_, ClientEvent::Disconnected).await;
}

/// 处理登录/注册成功：保存 token、切换监听状态并刷新房间。
async fn handle_session_(
    client_: &ImClient,
    token_handle_: &TokenHandle,
    event_tx_: &EventSender,
    watched_: &mut Option<Watched_>,
    session_: SessionInfo<ClientBump>,
) {
    stop_watched_(watched_);
    token_handle_.set_token_(Some(session_.token.as_str().to_string()));
    if send_event_(event_tx_, ClientEvent::Authenticated(session_.user)).await {
        let _ = refresh_rooms_(client_, event_tx_).await;
    }
}

/// 用 `abs_art` 的计时能力包装一次 unary 调用。
async fn with_timeout_<F, T>(future_: F, label_: &str) -> Result<T, String>
where
    F: core::future::Future<Output = RpcResult<T>>,
{
    let runtime_ = default_rt_();
    match TrTime::timeout(&runtime_, K_OPEN_TIMEOUT, future_).await {
        Ok(Ok(value_)) => Ok(value_),
        Ok(Err(error_)) => Err(format!("{label_}失败：{error_}")),
        Err(_) => Err(format!("{label_}超时（{} 秒）", K_OPEN_TIMEOUT.as_secs())),
    }
}

/// 列出房间并发送 `RoomsUpdated` 事件。
async fn refresh_rooms_(client_: &ImClient, event_tx_: &EventSender) -> bool {
    let bump_ = client_bump_(client_);
    let result_ = call_endpoint_with_owned_location_async::<
        ImClientConfig,
        ImPlugins,
        ClientBump,
        ClientBump,
        (),
        RoomList<ClientBump>,
    >(
        client_,
        AccessMethod::View,
        K_ROOMS_LOCATION.to_string(),
        (),
        bump_,
    )
    .may_cancel_with(NonCancellableToken::new());
    match with_timeout_(async move { result_.await }, "刷新房间列表").await {
        Ok(list_) => {
            send_event_(
                event_tx_,
                ClientEvent::RoomsUpdated(list_.rooms.into_iter().collect()),
            )
            .await
        }
        Err(detail_) => send_event_(event_tx_, ClientEvent::Error(detail_)).await,
    }
}

/// 打开某文字频道的 Pull/Push 流并启动两个本地任务。
async fn watch_channel_(
    client_: &ImClient,
    event_tx_: &EventSender,
    room_id_: u64,
    channel_id_: u64,
) -> Result<Watched_, String> {
    let events_location_ = channel_events_location(room_id_, channel_id_);
    let pull_flux_ = open_pull_(client_, &events_location_).await?;
    let messages_location_ = channel_messages_location(room_id_, channel_id_);
    let push_flux_ = open_push_(client_, &messages_location_).await?;

    let (send_tx_, send_rx_) = outbound_channel_();
    let cancel_ = Arc::new(CancellationSource::new());
    let runtime_ = default_rt_();
    let scope_ = runtime_.local_scope();
    let pull_handle_ =
        scope_.spawn_local(pull_loop_(pull_flux_, event_tx_.clone(), cancel_.clone()));
    pull_handle_.detach();
    let push_handle_ = scope_.spawn_local(push_loop_(
        push_flux_,
        send_rx_,
        event_tx_.clone(),
        client_bump_(client_),
    ));
    push_handle_.detach();
    Ok(Watched_ {
        room_id_,
        channel_id_,
        send_tx_,
        cancel_,
    })
}

/// 打开一个文字频道的 Pull 事件流。
async fn open_pull_(client_: &ImClient, location_: &str) -> Result<PullFlux, String> {
    let runtime_ = default_rt_();
    let future_ = async move {
        open_pull_async::<
            ImClientConfig,
            ImPlugins,
            ClientBump,
            ClientBump,
            ChannelEvent<ClientBump>,
        >(client_, location_, channel_events_info::<ClientBump>(), client_bump_(client_))
        .may_cancel_with(NonCancellableToken::new())
        .await
    };
    match TrTime::timeout(&runtime_, K_OPEN_TIMEOUT, future_).await {
        Ok(Ok(flux_)) => Ok(flux_),
        Ok(Err(error_)) => Err(format!("打开频道事件流失败：{error_}")),
        Err(_) => Err(format!(
            "打开频道事件流超时（{} 秒）",
            K_OPEN_TIMEOUT.as_secs()
        )),
    }
}

/// 打开一个文字频道的 Push 发送流。
async fn open_push_(client_: &ImClient, location_: &str) -> Result<PushFlux, String> {
    let runtime_ = default_rt_();
    let future_ = async move {
        open_push_async::<ImClientConfig, ImPlugins, ClientBump, ChannelPost<ClientBump>>(
            client_,
            location_,
            channel_messages_info::<ClientBump>(),
        )
        .may_cancel_with(NonCancellableToken::new())
        .await
    };
    match TrTime::timeout(&runtime_, K_OPEN_TIMEOUT, future_).await {
        Ok(Ok(flux_)) => Ok(flux_),
        Ok(Err(error_)) => Err(format!("打开频道发送流失败：{error_}")),
        Err(_) => Err(format!(
            "打开频道发送流超时（{} 秒）",
            K_OPEN_TIMEOUT.as_secs()
        )),
    }
}

/// Pull 读任务：过滤 `Ping`，把消息转发成 UI 事件。
async fn pull_loop_(mut flux_: PullFlux, event_tx_: EventSender, cancel_: Arc<CancellationSource>) {
    let mut items_ = flux_.pull_async().await;
    loop {
        match items_
            .next_async()
            .may_cancel_with(cancel_.child_token())
            .await
        {
            Ok(just_) => match just_.take() {
                ChannelEvent::Message(message_) => {
                    if !send_event_(&event_tx_, ClientEvent::Message(message_)).await {
                        break;
                    }
                }
                ChannelEvent::Ping => {}
            },
            Err(StreamError::EndOfStream)
            | Err(StreamError::Decode(_))
            | Err(StreamError::Cancelled) => break,
            Err(error_) => {
                let _ = send_event_(
                    &event_tx_,
                    ClientEvent::Error(format!("频道事件流失败：{error_}")),
                )
                .await;
                break;
            }
        }
    }
}

/// Push 写任务：把文本逐条写入请求 suffix；收到关闭时半关闭并等待回复。
async fn push_loop_(
    mut flux_: PushFlux,
    texts_: OutboundReceiver,
    event_tx_: EventSender,
    bump_: ClientBump,
) {
    let mut slots_ = flux_.pull_async().await;
    loop {
        match texts_.recv_async().await {
            Ok(text_) => {
                let slot_ = match slots_.next_async().await {
                    Ok(slot_) => slot_,
                    Err(error_) => {
                        let _ = send_event_(
                            &event_tx_,
                            ClientEvent::Error(format!("频道发送流失败：{error_}")),
                        )
                        .await;
                        break;
                    }
                };
                if let Err(error_) = slot_
                    .set_async(ChannelPost {
                        text: abs_str::String::from_str_in(&text_, bump_.clone()),
                    })
                    .await
                {
                    let _ = send_event_(
                        &event_tx_,
                        ClientEvent::Error(format!("发送消息失败：{error_}")),
                    )
                    .await;
                    break;
                }
            }
            Err(RecvError::Closed) => {
                // 切换频道 / 退出时关闭写入侧，让服务端读到 EOF 并回 200。
                let _ = slots_.finish_async().await;
                break;
            }
            Err(RecvError::Cancelled) => break,
        }
    }
}

/// 建立 TCP + smux 连接并返回 MPTP 客户端。
async fn connect_(
    server_: &str,
    proxy_: Option<&Socks5Proxy>,
    token_handle_: TokenHandle,
) -> Result<ImClient, String> {
    let runtime_ = default_rt_();
    let stream_ = if let Some(proxy_) = proxy_ {
        let future_ = connect_through_socks5_(server_, proxy_);
        match TrTime::timeout(&runtime_, K_CONNECT_TIMEOUT, future_).await {
            Ok(Ok(stream_)) => stream_,
            Ok(Err(detail_)) => return Err(detail_),
            Err(_) => {
                return Err(format!(
                    "通过 SOCKS5 代理连接服务器 {server_} 超时（{} 秒）",
                    K_CONNECT_TIMEOUT.as_secs()
                ));
            }
        }
    } else {
        let connect_future_ = TcpStream::connect(server_.to_string());
        match TrTime::timeout(&runtime_, K_CONNECT_TIMEOUT, connect_future_).await {
            Ok(Ok(stream_)) => stream_,
            Ok(Err(error_)) => return Err(format!("连接服务器 {server_} 失败：{error_}")),
            Err(_) => {
                return Err(format!(
                    "连接服务器 {server_} 超时（{} 秒）",
                    K_CONNECT_TIMEOUT.as_secs()
                ));
            }
        }
    };
    stream_
        .set_nodelay(true)
        .map_err(|error_| format!("设置 TCP_NODELAY 失败：{error_}"))?;

    let (read_half_, write_half_) = stream_.into_split();
    let rx_ = BuffRead::<TcpStream>::try_new(read_half_, K_RING_CAP, DefaultAllocConfig)
        .map_err(|error_| format!("初始化读环失败：{error_:?}"))?;
    let tx_ = BuffWrite::<TcpStream>::try_new(write_half_, K_RING_CAP, DefaultAllocConfig)
        .map_err(|error_| format!("初始化写环失败：{error_:?}"))?;

    let opts_ = BasicOpts::default();
    let handshake_future_ = async move {
        HandshakeAgent::new(tx_, rx_)
            .invite_async(&opts_, AcceptAllEntries)
            .await
    };
    let delivery_ = match TrTime::timeout(&runtime_, K_HANDSHAKE_TIMEOUT, handshake_future_).await {
        Ok(Ok(delivery_)) => delivery_,
        Ok(Err(error_)) => return Err(format!("smux 握手失败：{error_}")),
        Err(_) => {
            return Err(format!(
                "smux 握手超时（{} 秒）",
                K_HANDSHAKE_TIMEOUT.as_secs()
            ));
        }
    };
    let runtime_value_ = default_rt_();
    let (delivery_, conn_cfg_) = DefaultConnCfg::<
        ClientTx,
        ClientRx,
        NoMetrics,
        DefaultPolicy,
        abs_art_facade::Runtime,
    >::new_with_rt(delivery_, DefaultPolicy, runtime_value_);
    let connection_ = MuxConnection::new(delivery_, conn_cfg_);
    let shared_ = Shared::new(connection_, CoreAlloc);
    let low_level_ = MptpClient::<ImClientConfig>::new(shared_);
    let plugins_ = plugins_(token_handle_);
    Ok(PluggableMptpClient::new(low_level_, plugins_))
}
