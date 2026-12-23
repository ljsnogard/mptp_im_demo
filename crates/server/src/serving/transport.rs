//! 真实传输装配：compio TCP 监听 + smux 握手 + 每连接 `MptpServlet`。
//!
//! 每条 TCP 连接在本地任务（compio 当前运行时的执行器队列）里独立完成：
//!
//! 1. TCP 读写半边各自包成 `buffex_compio_adapt` 的 `BuffRead` / `BuffWrite`；
//! 2. `smux_core` 的 `HandshakeAgent::listen_async` 完成握手；
//! 3. 构造 `MuxConnection` 并绑定默认服务垛口（`K_DEFAULT_SERVING_DOCK`）；
//! 4. 装配本连接 `RadixRouter`（共享 `AppServices`、独立 `ConnectionServices`）与
//!    `MptpServlet`，并发处理该连接上的多条子流（每个已加入文字频道一条 Pull 与一条
//!    Push，以及 unary 调用）。
//!
//! 连接失败只结束该连接任务，不影响 `accept` 循环。
//!
//! # `transport`: real TCP + smux serving (compio)
//!
//! Every TCP connection runs as a task on the current compio runtime: compio socket halves
//! → buffex rings → smux handshake → `MuxConnection` → per-connection router + servlet.
//! Sub-streams of one connection are driven concurrently.

use core::future::Future;
use std::{sync::Arc, time::Duration};

use abs_art_facade::{self, TrJoinHandle, TrLocalScope, default_rt_};
use buffex_compio_adapt::{BuffRead, BuffWrite, DefaultAllocConfig};
use compio::net::{TcpListener, TcpStream};
use mptp_serving::{AppServices, DefaultBump};
use mptp_smux::{K_DEFAULT_SERVING_DOCK, serving::MptpServlet};
use smux_core::x_deps::abs_smux::conn::TrConnection;
use smux_core::{
    connection::{DefaultConnCfg, Dock, MuxConnection},
    flow_ctrl::DefaultPolicy,
    handshake::{
        agent::{AcceptAllEntries, HandshakeAgent},
        opts::BasicOpts,
    },
    metrics::NoMetrics,
};

use crate::{
    channel::ChannelHub,
    config::{K_CONN_RING_CAP, K_LISTEN_RESERVE, K_PING_INTERVAL, ServerConfig},
    db::open_database_,
    error::ImServerError,
    serving::{
        build_router_,
        types::{ServerRx, ServerTx, request_bump_},
    },
    state::AppState,
};

/// 运行 IM 服务端直到进程被终止。
///
/// 监听地址与数据库路径来自 [`ServerConfig`]：默认 `0.0.0.0:7777` 与 `im_demo.db`。
/// 内部构造 compio 运行时，经 `abs_art` 的本地作用域并发处理所有连接。
///
/// # Errors
///
/// 监听地址非法、绑定失败、数据库打开失败或运行时构造失败时返回 [`ImServerError`]。
pub fn run_main() -> Result<(), ImServerError> {
    let config_ = ServerConfig::from_env_and_args(std::env::args())?;
    let runtime_ = compio::runtime::Runtime::new().map_err(ImServerError::runtime_build_)?;
    runtime_.block_on(async move { serve_until_terminated_(config_).await })
}

/// 在已经就绪的 compio 运行时上下文内运行服务端，直到进程被终止。
async fn serve_until_terminated_(config_: ServerConfig) -> Result<(), ImServerError> {
    let art_rt_ = default_rt_();
    let scope_ = art_rt_.local_scope();
    let server_scope_ = scope_.clone();
    scope_
        .run_until(async move {
            serve_async_(&server_scope_, config_, core::future::pending::<()>()).await
        })
        .await
}

/// 绑定监听地址并在本地作用域上服务，直到 `shutdown_` 完成。
pub(crate) async fn serve_async_<S, F>(
    scope_: &S,
    config_: ServerConfig,
    shutdown_: F,
) -> Result<(), ImServerError>
where
    S: TrLocalScope,
    F: Future<Output = ()>,
{
    let listener_ = TcpListener::bind(config_.bind_addr())
        .await
        .map_err(|source_| ImServerError::bind_(config_.bind_addr().to_string(), source_))?;
    serve_on_listener_(scope_, listener_, config_, shutdown_).await
}

/// 在已绑定的 `TcpListener` 上服务，直到 `shutdown_` 完成。
///
/// 启动时打开 Turso 数据库、加载目录/会话并启动数据库 actor，再把共享 [`AppState`]
/// 放进 `AppServices`；`accept` 循环为每条连接投递一个本地任务。
async fn serve_on_listener_<S, F>(
    scope_: &S,
    listener_: TcpListener,
    config_: ServerConfig,
    shutdown_: F,
) -> Result<(), ImServerError>
where
    S: TrLocalScope,
    F: Future<Output = ()>,
{
    let local_addr_ = listener_
        .local_addr()
        .map_err(|source_| ImServerError::bind_("已绑定的监听地址", source_))?;
    let bump_ = request_bump_()?;
    let db_init_ = open_database_(config_.db_path(), bump_.clone()).await?;
    let state_ = AppState {
        directory_: db_init_.directory_,
        sessions_: db_init_.sessions_,
        db_: db_init_.handle_,
        channels_: ChannelHub::new_(K_PING_INTERVAL, bump_.clone()),
    };

    let mut app_ = AppServices::new_in(bump_.clone());
    app_.insert(state_);
    let app_services_ = Arc::new_in(app_, bump_);

    eprintln!(
        "[im_server] 监听 {local_addr_}，数据库 {}",
        config_.db_path()
    );
    accept_loop_(scope_, listener_, app_services_, shutdown_).await
}

/// `accept` 循环：为每条连接投递一个本地任务；`shutdown_` 完成时返回。
async fn accept_loop_<S, F>(
    scope_: &S,
    listener_: TcpListener,
    app_services_: Arc<AppServices<DefaultBump>, DefaultBump>,
    shutdown_: F,
) -> Result<(), ImServerError>
where
    S: TrLocalScope,
    F: Future<Output = ()>,
{
    let mut shutdown_ = Box::pin(shutdown_);
    loop {
        let accept_ = Box::pin(listener_.accept());
        match futures::future::select(shutdown_, accept_).await {
            futures::future::Either::Left(((), _accept_)) => {
                eprintln!("[im_server] 收到关闭信号，停止接受新连接");
                return Ok(());
            }
            futures::future::Either::Right((accepted_, shutdown_back_)) => {
                shutdown_ = shutdown_back_;
                match accepted_ {
                    Ok((stream_, peer_)) => {
                        let services_ = Arc::clone(&app_services_);
                        let handle_ = scope_.spawn_local(async move {
                            if let Err(err_) = serve_connection_(stream_, services_).await {
                                eprintln!("[im_server] 连接 {peer_} 结束：{err_}");
                            }
                        });
                        handle_.detach();
                    }
                    Err(err_) => {
                        // 单次 accept 失败（如 fd 暂时耗尽）不应终止服务；稍后重试。
                        eprintln!("[im_server] accept 失败：{err_}；稍后重试");
                        let runtime_ = default_rt_();
                        abs_art_facade::TrDelay::delay(&runtime_, Duration::from_millis(50u64))
                            .await;
                    }
                }
            }
        }
    }
}

/// 服务一条 TCP 连接：smux 握手 → `MuxConnection` → 本连接 router + `MptpServlet`。
async fn serve_connection_(
    stream_: TcpStream,
    app_services_: Arc<AppServices<DefaultBump>, DefaultBump>,
) -> Result<(), ImServerError> {
    let _ = stream_.set_nodelay(true);
    let (read_half_, write_half_) = stream_.into_split();
    let rx_ = BuffRead::<TcpStream>::try_new(read_half_, K_CONN_RING_CAP, DefaultAllocConfig)
        .map_err(|err_| ImServerError::ring_setup_(format!("{err_:?}")))?;
    let tx_ = BuffWrite::<TcpStream>::try_new(write_half_, K_CONN_RING_CAP, DefaultAllocConfig)
        .map_err(|err_| ImServerError::ring_setup_(format!("{err_:?}")))?;

    let opts_ = BasicOpts::default();
    let delivery_ = HandshakeAgent::new(tx_, rx_)
        .listen_async(&opts_, AcceptAllEntries)
        .await
        .map_err(|err_| ImServerError::handshake_(format!("{err_:?}")))?;

    let art_rt_ = default_rt_();
    let (delivery_, conn_cfg_) = DefaultConnCfg::<
        ServerTx,
        ServerRx,
        NoMetrics,
        DefaultPolicy,
        abs_art_facade::Runtime,
    >::new_with_rt(delivery_, DefaultPolicy, art_rt_);
    let conn_ = MuxConnection::new(delivery_, conn_cfg_);
    let mut binding_ = conn_
        .bind_async(Dock::new(u32::from(K_DEFAULT_SERVING_DOCK)))
        .await
        .map_err(|err_| ImServerError::dock_bind_(format!("{err_:?}")))?;

    let state_ = app_services_
        .get::<AppState>()
        .cloned()
        .ok_or_else(|| ImServerError::router_build_("应用作用域缺少 AppState"))?;
    let bump_ = request_bump_()?;
    let router_ = build_router_(app_services_, state_, bump_.clone())?;
    let servlet_ = Arc::new(MptpServlet::new_with(router_, bump_));
    let mut listener_ = servlet_
        .listen_async(&mut binding_, K_LISTEN_RESERVE)
        .await
        .map_err(|err_| ImServerError::serve_(err_.to_string()))?;

    // 同一连接上同时存在多条长期子流（每个文字频道的 Pull 与 Push）。每条子流作为一个
    // 独立的本地任务运行；accept 循环只负责接收，因此第一条无限流不会饿死后续子流。
    let scope_ = default_rt_().local_scope();
    loop {
        match servlet_.accept_async(&mut listener_).await {
            Ok(session_) => {
                let servlet_child_ = Arc::clone(&servlet_);
                let handle_ = scope_.spawn_local(async move {
                    match servlet_child_.serve_session_async(session_).await {
                        Ok(_outcome_) => {}
                        Err(err_) => eprintln!("[im_server] 子流处理失败：{err_}"),
                    }
                });
                handle_.detach();
            }
            Err(err_) => {
                // 连接级错误：结束本连接任务；accept 循环继续服务其它连接。
                return Err(ImServerError::serve_(err_.to_string()));
            }
        }
    }
}

#[cfg(test)]
mod tests_ {
    use std::net::SocketAddr;

    use abs_art_facade::TrLocalScope;
    use futures::channel::oneshot;
    use im_client::{ClientEvent, EventReceiver, start};
    use im_protocol::{ChannelKind, RoomInfo, UserInfo};

    use super::*;

    /// 客户端 DTO 的 arena 类型（与 `im_client::ClientBump` 同型）。
    type ClientBump = mptp_smux::DefaultBump;

    /// 等待客户端下一条指定事件，超时或断开时 panic。
    async fn recv_event_(receiver_: &EventReceiver) -> ClientEvent {
        let runtime_ = default_rt_();
        match abs_art_facade::TrTime::timeout(&runtime_, Duration::from_secs(10u64), async move {
            receiver_.recv_async().await
        })
        .await
        {
            Ok(Ok(event_)) => event_,
            Ok(Err(_)) => panic!("客户端事件通道已关闭"),
            Err(_) => panic!("等待客户端事件超时"),
        }
    }

    /// 等待认证成功事件。
    async fn wait_authenticated_(receiver_: &EventReceiver) -> UserInfo<ClientBump> {
        loop {
            match recv_event_(receiver_).await {
                ClientEvent::Authenticated(user_) => return user_,
                ClientEvent::Error(detail_) => panic!("认证失败：{detail_}"),
                ClientEvent::Disconnected => panic!("认证前连接断开"),
                _ => {}
            }
        }
    }

    /// 等待房间列表刷新事件。
    async fn wait_rooms_(receiver_: &EventReceiver) -> Vec<RoomInfo<ClientBump>> {
        loop {
            match recv_event_(receiver_).await {
                ClientEvent::RoomsUpdated(rooms_) => return rooms_,
                ClientEvent::Error(detail_) => panic!("刷新房间失败：{detail_}"),
                ClientEvent::Disconnected => panic!("刷新房间前连接断开"),
                _ => {}
            }
        }
    }

    /// 等待满足条件的房间列表刷新事件。
    async fn wait_rooms_matching_(
        receiver_: &EventReceiver,
        predicate_: impl Fn(&[RoomInfo<ClientBump>]) -> bool,
    ) -> Vec<RoomInfo<ClientBump>> {
        loop {
            match recv_event_(receiver_).await {
                ClientEvent::RoomsUpdated(rooms_) if predicate_(&rooms_) => return rooms_,
                ClientEvent::RoomsUpdated(_) => {}
                ClientEvent::Error(detail_) => panic!("刷新房间失败：{detail_}"),
                ClientEvent::Disconnected => panic!("刷新房间前连接断开"),
                _ => {}
            }
        }
    }

    /// 等待某频道订阅成功事件。
    async fn wait_subscribed_(receiver_: &EventReceiver) -> (u64, u64) {
        loop {
            match recv_event_(receiver_).await {
                ClientEvent::ChannelSubscribed {
                    room_id,
                    channel_id,
                } => return (room_id, channel_id),
                ClientEvent::Error(detail_) => panic!("订阅频道失败：{detail_}"),
                ClientEvent::Disconnected => panic!("订阅频道前连接断开"),
                _ => {}
            }
        }
    }

    /// 等待指定文本的消息事件。
    async fn wait_message_text_(
        receiver_: &EventReceiver,
        expected_: &str,
    ) -> im_protocol::ChatMessage<ClientBump> {
        loop {
            match recv_event_(receiver_).await {
                ClientEvent::Message(message_) if message_.text.as_str() == expected_ => {
                    return message_;
                }
                ClientEvent::Message(_) => {}
                ClientEvent::Error(detail_) => panic!("等待消息时出错：{detail_}"),
                ClientEvent::Disconnected => panic!("等待消息前连接断开"),
                _ => {}
            }
        }
    }

    /// 等待一次客户端错误事件。
    async fn wait_error_(receiver_: &EventReceiver) -> String {
        loop {
            match recv_event_(receiver_).await {
                ClientEvent::Error(detail_) => return detail_,
                ClientEvent::Disconnected => panic!("等待错误前连接断开"),
                _ => {}
            }
        }
    }

    /// 测试认证失败、创建房间/频道、切换频道与离开房间。
    /// Test failed auth, room/channel creation, channel switching and leaving a room.
    ///
    /// - 手段：启动内存数据库服务端；先以不存在的用户登录并期待错误；再注册 alice，
    ///   创建房间与一个额外文字频道，先后监听两个文字频道并发送消息；最后离开房间并验证
    ///   房间列表中 joined 变回 false。
    /// - 判断：登录失败产生 Error；创建房间自动生成文字/语音频道；消息的 channel_id 与
    ///   当前监听频道一致；离开后 joined 为 false。
    ///
    /// - Means: start the server over an in-memory database; attempt a login for a missing
    ///   user and expect an error; register alice, create a room and an extra text channel,
    ///   watch both text channels and send on each; finally leave the room and verify
    ///   `joined` becomes false.
    /// - Verdict: the failed login yields an Error; a created room gets default text/voice
    ///   channels; message channel ids match the watched channel; leaving clears `joined`.
    #[compio::test]
    async fn e2e_auth_errors_and_channel_switch_() {
        let listener_ = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定测试端口");
        let addr_ = listener_.local_addr().expect("取得测试端口地址");
        let config_ = ServerConfig::with_db_path(addr_, ":memory:");
        let (shutdown_tx_, shutdown_rx_) = oneshot::channel::<()>();
        let scope_ = default_rt_().local_scope();
        let server_scope_ = scope_.clone();
        let server_handle_ = scope_.spawn_local(async move {
            serve_on_listener_(&server_scope_, listener_, config_, async move {
                let _ = shutdown_rx_.await;
            })
            .await
        });

        let (conn_, events_) = start(addr_.to_string()).expect("启动客户端");
        let rx_ = events_.into_receiver();
        assert_eq!(recv_event_(&rx_).await, ClientEvent::Connected);

        // 不存在的用户登录失败，连接仍可继续使用。
        conn_.login("nobody", "password123").expect("提交登录");
        let detail_ = wait_error_(&rx_).await;
        assert!(detail_.contains("登录失败"), "应报告登录失败：{detail_}");

        // 注册后创建房间与额外文字频道。
        conn_.register("alice", "password123").expect("提交注册");
        let _ = wait_authenticated_(&rx_).await;
        let _ = wait_rooms_(&rx_).await;

        conn_.create_room("rust").expect("提交创建房间");
        let rooms_ = wait_rooms_matching_(&rx_, |rooms_| {
            rooms_
                .iter()
                .any(|room_| room_.name.as_str() == "rust" && room_.joined)
        })
        .await;
        let rust_ = rooms_
            .iter()
            .find(|room_| room_.name.as_str() == "rust")
            .cloned()
            .expect("应创建出 rust 房间");
        assert!(rust_.channels.iter().any(|c_| c_.kind == ChannelKind::Text));
        assert!(
            rust_
                .channels
                .iter()
                .any(|c_| c_.kind == ChannelKind::Voice)
        );
        let text_channel_ = rust_
            .channels
            .iter()
            .find(|c_| c_.kind == ChannelKind::Text)
            .cloned()
            .expect("应有默认文字频道");

        conn_
            .create_channel(rust_.id, "random", ChannelKind::Text)
            .expect("提交创建频道");
        let rooms_ = wait_rooms_matching_(&rx_, |rooms_| {
            rooms_
                .iter()
                .find(|room_| room_.id == rust_.id)
                .is_some_and(|room_| room_.channels.iter().any(|c_| c_.name.as_str() == "random"))
        })
        .await;
        let random_ = rooms_
            .iter()
            .find(|room_| room_.id == rust_.id)
            .and_then(|room_| {
                room_
                    .channels
                    .iter()
                    .find(|c_| c_.name.as_str() == "random")
            })
            .cloned()
            .expect("应创建出 random 频道");

        // 监听第一个文字频道并收发消息。
        conn_
            .watch_channel(rust_.id, text_channel_.id)
            .expect("监听默认频道");
        assert_eq!(wait_subscribed_(&rx_).await, (rust_.id, text_channel_.id));
        conn_.send_message("first channel").expect("发送消息");
        let message_ = wait_message_text_(&rx_, "first channel").await;
        assert_eq!(message_.channel_id, text_channel_.id);

        // 切换到第二个文字频道并确认消息落在新频道。
        conn_
            .watch_channel(rust_.id, random_.id)
            .expect("监听 random 频道");
        assert_eq!(wait_subscribed_(&rx_).await, (rust_.id, random_.id));
        conn_.send_message("second channel").expect("发送消息");
        let message_ = wait_message_text_(&rx_, "second channel").await;
        assert_eq!(message_.channel_id, random_.id);

        // 离开房间后 joined 变回 false。
        conn_.leave_room(rust_.id).expect("提交离开房间");
        let rooms_ = wait_rooms_matching_(&rx_, |rooms_| {
            rooms_
                .iter()
                .find(|room_| room_.id == rust_.id)
                .is_some_and(|room_| !room_.joined)
        })
        .await;
        assert!(
            rooms_
                .iter()
                .find(|room_| room_.id == rust_.id)
                .is_some_and(|room_| !room_.joined)
        );

        drop(conn_);
        let _ = shutdown_tx_.send(());
        let server_result_ = server_handle_.await;
        assert!(
            server_result_.is_ok(),
            "服务任务不应 panic：{server_result_:?}"
        );
        assert!(server_result_.expect("服务任务完成").is_ok());
    }

    /// 测试完整产品流程：注册/登录、房间与频道、按频道收发、双客户端广播与登出。
    /// Test the full product flow: auth, rooms/channels, per-channel messaging, two-client
    /// broadcast and logout.
    ///
    /// - 手段：用内存数据库启动服务端；alice 注册并加入预置房间，监听其中的文字频道并发送
    ///   一条消息；bob 再注册、加入同一房间并监听同一频道，发送消息；最后 alice 注销并
    ///   验证后续操作被拒绝。
    /// - 判断：alice 收到自己的消息（sender/sender_id 正确），bob 收到自己的消息且 alice
    ///   也收到 bob 的消息；房间/频道标识一致；注销后创建房间返回认证错误。
    ///
    /// - Means: start the server over an in-memory database; alice registers, joins the
    ///   seeded room, watches its text channel and sends; bob registers, joins the same room,
    ///   watches the same channel and sends; alice logs out and a follow-up operation is
    ///   rejected.
    /// - Verdict: alice receives her own message with correct sender fields, bob receives
    ///   his message and alice receives bob's message; logout makes further operations fail
    ///   with an auth error.
    #[compio::test]
    async fn e2e_product_flow_() {
        let listener_ = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定测试端口");
        let addr_ = listener_.local_addr().expect("取得测试端口地址");
        let config_ = ServerConfig::with_db_path(addr_, ":memory:");
        let (shutdown_tx_, shutdown_rx_) = oneshot::channel::<()>();
        let scope_ = default_rt_().local_scope();
        let server_scope_ = scope_.clone();
        let server_handle_ = scope_.spawn_local(async move {
            serve_on_listener_(&server_scope_, listener_, config_, async move {
                let _ = shutdown_rx_.await;
            })
            .await
        });

        // alice：连接、注册、加入房间、监听文字频道并发送消息。
        let (alice_conn_, alice_events_) = start(addr_.to_string()).expect("启动 alice 客户端");
        let alice_rx_ = alice_events_.into_receiver();
        assert_eq!(recv_event_(&alice_rx_).await, ClientEvent::Connected);
        alice_conn_
            .register("alice", "password123")
            .expect("提交注册");
        let alice_user_ = wait_authenticated_(&alice_rx_).await;
        assert_eq!(alice_user_.username.as_str(), "alice");
        let rooms_ = wait_rooms_(&alice_rx_).await;
        let general_ = rooms_
            .iter()
            .find(|room_| room_.name.as_str() == "general")
            .expect("应有预置房间 general");
        assert!(!general_.joined);
        alice_conn_.join_room(general_.id).expect("提交加入房间");
        let rooms_ = wait_rooms_(&alice_rx_).await;
        let general_ = rooms_
            .iter()
            .find(|room_| room_.id == general_.id)
            .expect("房间应仍在");
        assert!(general_.joined, "加入后 joined 应为 true");
        let text_channel_ = general_
            .channels
            .iter()
            .find(|channel_| channel_.kind == ChannelKind::Text)
            .expect("应有文字频道");
        assert!(
            general_
                .channels
                .iter()
                .any(|channel_| channel_.kind == ChannelKind::Voice)
        );
        alice_conn_
            .watch_channel(general_.id, text_channel_.id)
            .expect("提交监听频道");
        let subscribed_ = wait_subscribed_(&alice_rx_).await;
        assert_eq!(subscribed_, (general_.id, text_channel_.id));
        alice_conn_
            .send_message("hello from alice")
            .expect("提交消息");
        let alice_message_ = wait_message_text_(&alice_rx_, "hello from alice").await;
        assert_eq!(alice_message_.seq, 1u64);
        assert_eq!(alice_message_.sender.as_str(), "alice");
        assert_eq!(alice_message_.sender_id, alice_user_.id);
        assert_eq!(alice_message_.room_id, general_.id);
        assert_eq!(alice_message_.channel_id, text_channel_.id);
        assert!(alice_message_.timestamp_ms > 0u64);

        // bob：后加入同一频道，收到自己与 alice 都能看到彼此的新消息。
        let (bob_conn_, bob_events_) = start(addr_.to_string()).expect("启动 bob 客户端");
        let bob_rx_ = bob_events_.into_receiver();
        assert_eq!(recv_event_(&bob_rx_).await, ClientEvent::Connected);
        bob_conn_.register("bob", "password123").expect("提交注册");
        let bob_user_ = wait_authenticated_(&bob_rx_).await;
        assert_eq!(bob_user_.username.as_str(), "bob");
        let _ = wait_rooms_(&bob_rx_).await;
        bob_conn_.join_room(general_.id).expect("bob 加入房间");
        let _ = wait_rooms_(&bob_rx_).await;
        bob_conn_
            .watch_channel(general_.id, text_channel_.id)
            .expect("bob 监听频道");
        let _ = wait_subscribed_(&bob_rx_).await;
        bob_conn_
            .send_message("hello from bob")
            .expect("bob 发送消息");
        let bob_message_ = wait_message_text_(&bob_rx_, "hello from bob").await;
        assert_eq!(bob_message_.sender.as_str(), "bob");
        assert_eq!(bob_message_.sender_id, bob_user_.id);
        let alice_sees_ = wait_message_text_(&alice_rx_, "hello from bob").await;
        assert_eq!(alice_sees_.seq, bob_message_.seq);
        assert_eq!(alice_sees_.sender.as_str(), "bob");

        // alice 注销后受保护操作应返回认证错误。
        alice_conn_.logout().expect("提交注销");
        match recv_event_(&alice_rx_).await {
            ClientEvent::LoggedOut => {}
            ClientEvent::Error(detail_) => panic!("注销失败：{detail_}"),
            other_ => panic!("注销后应收到 LoggedOut：{other_:?}"),
        }
        alice_conn_
            .create_room("after logout")
            .expect("提交创建房间");
        let detail_ = wait_error_(&alice_rx_).await;
        assert!(
            detail_.contains("401") || detail_.contains("Unauthorized") || detail_.contains("未"),
            "注销后应返回认证错误：{detail_}"
        );

        drop(bob_conn_);
        drop(alice_conn_);
        let _ = shutdown_tx_.send(());
        let server_result_ = server_handle_.await;
        assert!(
            server_result_.is_ok(),
            "服务任务不应 panic：{server_result_:?}"
        );
        assert!(
            server_result_.expect("服务任务完成").is_ok(),
            "优雅关闭应返回 Ok"
        );
    }

    /// 测试服务端接受裸 TCP 连接后不崩溃，且仍可继续接受后续连接并优雅关闭。
    /// Test that the server survives a bare TCP connection, keeps accepting later
    /// connections, and shuts down cleanly.
    ///
    /// - 手段：绑定 `127.0.0.1:0`，启动服务循环（内存数据库）；先建立一条不做 smux
    ///   握手的裸连接并关闭，再建立第二条连接，最后触发 shutdown 并等待服务任务。
    /// - 判断：两条连接都能建立；shutdown 后服务任务返回 `Ok(())`。
    ///
    /// - Means: bind `127.0.0.1:0`, start the serving loop over an in-memory database,
    ///   open a bare TCP connection without smux handshake, open a second connection, then
    ///   trigger shutdown and join the server task.
    /// - Verdict: both connects succeed and the server task returns `Ok(())`.
    #[compio::test]
    async fn accept_loop_survives_bare_connection_() {
        let listener_ = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定测试端口");
        let addr_: SocketAddr = listener_.local_addr().expect("取得测试端口地址");
        let config_ = ServerConfig::with_db_path(addr_, ":memory:");
        let (shutdown_tx_, shutdown_rx_) = oneshot::channel::<()>();
        let scope_ = default_rt_().local_scope();
        let server_scope_ = scope_.clone();
        let server_handle_ = scope_.spawn_local(async move {
            serve_on_listener_(&server_scope_, listener_, config_, async move {
                let _ = shutdown_rx_.await;
            })
            .await
        });

        let first_ = TcpStream::connect(addr_).await.expect("第一次连接");
        drop(first_);
        let runtime_ = default_rt_();
        abs_art_facade::TrDelay::delay(&runtime_, Duration::from_millis(80u64)).await;

        let second_ = TcpStream::connect(addr_).await.expect("第二次连接");
        drop(second_);
        let runtime_ = default_rt_();
        abs_art_facade::TrDelay::delay(&runtime_, Duration::from_millis(80u64)).await;

        let _ = shutdown_tx_.send(());
        let server_result_ = server_handle_.await;
        assert!(
            server_result_.is_ok(),
            "服务任务不应 panic：{server_result_:?}"
        );
        let server_result_ = server_result_.expect("服务任务完成");
        assert!(
            server_result_.is_ok(),
            "优雅关闭应返回 Ok：{server_result_:?}"
        );
    }
}
