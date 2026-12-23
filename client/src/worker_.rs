//! 后台连接线程：真实 TCP + smux 连接、Pull 读循环与 Call 发送。
//!
//! 线程模型：
//!
//! 1. [`worker_main_`] 在独立 `std::thread` 上构建 tokio `current_thread` 运行时；
//! 2. 在运行时上下文内取 `abs_art_facade::default_rt_()` 与它的线程本地 `LocalSet`
//!    作用域（smux 连接的内部循环与 `BuffWrite` 的后台泵都投递到这条队列）；
//! 3. 用 `scope.run_until(...)` 驱动 [`worker_async_`]：它建立连接、打开 Pull，
//!    把 Pull 读循环作为本地任务投递，然后反复处理 UI 命令直到连接结束或 UI 释放连接。
//!
//! 这样 `!Send` 的 typed flux（`TypedJustFlux` 内部使用 `Rc`）与宏生成的 `ClientProxy`
//! 调用都留在同一条线程上，UI 侧只接触可跨线程的 mpsc 通道。

use std::time::Duration;

use buffex_tokio_adapt::{BuffRead, BuffWrite, DefaultAllocConfig};
use im_protocol::{
    ChatPost, ChatService, ChatSvc, K_DEFAULT_ROOM, K_ROOM_EVENTS_LOCATION, RoomEvent,
    chat_pull_info,
};
use mptp_smux::client::{MptpClient, config::ChannelRx};
use rpc_core_v1::{
    client::{MptpPlugins, PluggableMptpClient, TrRpcClientExt, open_pull_async},
    stream::{StreamError, TypedJustFlux},
    x_deps::{
        abs_art_facade::{self, TrLocalScope},
        abs_async_iter::{TrAsyncIterator, TrFlux},
        abs_buff::{TrBuffRead, buffer::TrConsumerState},
        abs_cancel::{NonCancellableToken, TrMayCancel},
        abs_mm::CoreAlloc,
        mm_ptr::Shared,
    },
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
use tokio::{net::TcpStream, sync::mpsc, time::timeout};

use crate::event_::ClientEvent;

/// 传输环容量（与 `rpc_core_v1` 端到端测试保持一致）。
const K_RING_CAP: usize = 64usize * 1024usize;

/// 建连超时：避免目标不可达时后台线程无限挂起。
const K_CONNECT_TIMEOUT: Duration = Duration::from_secs(10u64);

/// smux 握手超时。
const K_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10u64);

/// 打开 Pull 流的超时。
const K_OPEN_TIMEOUT: Duration = Duration::from_secs(10u64);

/// 一次 `Call` 发送的等待上限；避免服务端无响应时阻塞 UI 命令处理。
const K_SEND_TIMEOUT: Duration = Duration::from_secs(10u64);

/// 传输写半边类型。
type ClientTx = BuffWrite<tokio::net::tcp::OwnedWriteHalf>;

/// 传输读半边类型。
type ClientRx = BuffRead<tokio::net::tcp::OwnedReadHalf>;

/// smux 连接配置。
type ImConnCfg =
    DefaultConnCfg<ClientTx, ClientRx, NoMetrics, DefaultPolicy, abs_art_facade::Runtime>;

/// 一条 smux 连接。
type ImConn = MuxConnection<ImConnCfg>;

/// 客户端配置。
type ImClientConfig = rpc_core_v1::ClientConfig<ImConn>;

/// 标准 MPTP 客户端：低层 [`MptpClient`] 加上空的插件管理器。
///
/// 本 demo 不启用 cookie / 凭据 / 自动重试插件；`ChatService` 的 `ClientProxy` 与
/// `open_pull_async` 都要求这个标准客户端形状。
type ImClient = PluggableMptpClient<ImClientConfig, MptpPlugins>;

/// 后台连接线程从 UI 收到的命令。
pub(crate) enum Command {
    /// 发送一条文本消息；后台线程补齐发送者后通过 `ChatService` Call 发送。
    SendText(String),

    /// UI 释放连接时发出：处理完已排队的消息后关闭连接。
    Shutdown,
}

/// Pull 读循环结束的原因；由 [`worker_async_`] 转成 UI 事件。
enum PullEnd {
    /// 流正常结束（对端关闭或连接断开导致解码读到 EOF）。
    Ended,

    /// 底层传输错误。
    Transport(String),
}

/// 后台连接线程入口：构建 tokio 运行时与 `LocalSet`，驱动异步 worker 直到结束。
pub(crate) fn worker_main_(
    server: String,
    nickname: String,
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::UnboundedSender<ClientEvent>,
) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = event_tx.send(ClientEvent::Error(format!(
                "构建 tokio 运行时失败：{error}"
            )));
            let _ = event_tx.send(ClientEvent::Disconnected);
            return;
        }
    };

    runtime.block_on(async move {
        // smux 连接的四个内部循环以及 `BuffWrite` 的后台泵都通过 abs_art 的线程本地
        // `LocalSet` 投递，因此这里必须取同一份作用域并用 `run_until` 驱动它。
        let runtime_value = abs_art_facade::default_rt_();
        let scope = runtime_value.local_scope();
        scope
            .run_until(worker_async_(server, nickname, command_rx, event_tx))
            .await;
    });
}

/// 异步 worker：建连 → 打开 Pull → 循环处理发送命令 → 收尾。
async fn worker_async_(
    server: String,
    nickname: String,
    mut command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::UnboundedSender<ClientEvent>,
) {
    let client = match connect_(&server).await {
        Ok(client) => client,
        Err(detail) => {
            let _ = event_tx.send(ClientEvent::Error(detail));
            let _ = event_tx.send(ClientEvent::Disconnected);
            return;
        }
    };

    // 1. 打开 Pull 流：一次性得到 `'static` 的 typed flux，随后可移入本地任务。
    let pull_flux: TypedJustFlux<'static, ChannelRx<ImClientConfig>, RoomEvent> = match timeout(
        K_OPEN_TIMEOUT,
        open_pull_async::<ImClientConfig, MptpPlugins, RoomEvent>(
            &client,
            K_ROOM_EVENTS_LOCATION,
            chat_pull_info(),
        )
        .may_cancel_with(NonCancellableToken::new()),
    )
    .await
    {
        Ok(Ok(flux)) => flux,
        Ok(Err(error)) => {
            let _ = event_tx.send(ClientEvent::Error(format!("打开 Pull 流失败：{error}")));
            let _ = event_tx.send(ClientEvent::Disconnected);
            return;
        }
        Err(_) => {
            let _ = event_tx.send(ClientEvent::Error(format!(
                "打开 Pull 流超时（{} 秒）",
                K_OPEN_TIMEOUT.as_secs()
            )));
            let _ = event_tx.send(ClientEvent::Disconnected);
            return;
        }
    };

    // 2. Pull 读循环作为本地任务投递到同一 `LocalSet`；结束原因由 worker 统一转成事件。
    let pull_event_tx = event_tx.clone();
    let mut pull_handle = tokio::task::spawn_local(pull_loop_(pull_flux, pull_event_tx));

    // 3. 用协议端宏生成的 ClientProxy 发送消息；Pull 已打开后再通知 UI 已连接。
    let proxy = client.call::<ChatSvc>();
    if event_tx.send(ClientEvent::Connected).is_ok() {
        loop {
            tokio::select! {
                // 优先处理命令：释放连接前已排队的消息仍会写出。
                biased;
                command = command_rx.recv() => match command {
                    Some(Command::SendText(text)) => {
                        let post = ChatPost { sender: nickname.clone(), text };
                        let sent = timeout(
                            K_SEND_TIMEOUT,
                            proxy
                                .send_message(K_DEFAULT_ROOM.to_string(), post)
                                .may_cancel_with(NonCancellableToken::new()),
                        )
                        .await;
                        match sent {
                            Ok(Ok(_message)) => {}
                            Ok(Err(error)) => {
                                let _ = event_tx
                                    .send(ClientEvent::Error(format!("发送消息失败：{error}")));
                                break;
                            }
                            Err(_) => {
                                let _ = event_tx.send(ClientEvent::Error(format!(
                                    "发送消息超时（{} 秒）",
                                    K_SEND_TIMEOUT.as_secs()
                                )));
                                break;
                            }
                        }
                    }
                    Some(Command::Shutdown) | None => break,
                },
                // UI 丢弃了事件接收端：继续连接也没有接收方，主动收尾释放资源。
                _ = event_tx.closed() => break,
                // Pull 流结束（服务端关闭 / 传输错误 / 任务异常）：连接已不可用，收尾。
                pull_outcome = &mut pull_handle => {
                    match pull_outcome {
                        Ok(PullEnd::Ended) => {}
                        Ok(PullEnd::Transport(detail)) => {
                            let _ = event_tx
                                .send(ClientEvent::Error(format!("Pull 流传输错误：{detail}")));
                        }
                        Err(error) => {
                            let _ = event_tx
                                .send(ClientEvent::Error(format!("Pull 任务异常结束：{error}")));
                        }
                    }
                    break;
                }
            }
        }
    }

    // 4. 收尾：中止仍在运行的 Pull 任务并释放连接。
    if !pull_handle.is_finished() {
        pull_handle.abort();
    }
    drop(proxy);
    // `client` 在函数返回时释放；smux 连接随共享引用归零而关闭。
    drop(client);
    let _ = event_tx.send(ClientEvent::Disconnected);
}

/// 建立 TCP + smux 连接并返回 MPTP 客户端。
async fn connect_(server: &str) -> Result<ImClient, String> {
    let stream = match timeout(K_CONNECT_TIMEOUT, TcpStream::connect(server)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => return Err(format!("连接服务器 {server} 失败：{error}")),
        Err(_) => {
            return Err(format!(
                "连接服务器 {server} 超时（{} 秒）",
                K_CONNECT_TIMEOUT.as_secs()
            ));
        }
    };
    stream
        .set_nodelay(true)
        .map_err(|error| format!("设置 TCP_NODELAY 失败：{error}"))?;

    let (read, write) = stream.into_split();
    let rx = BuffRead::try_new(read, K_RING_CAP, DefaultAllocConfig)
        .map_err(|error| format!("初始化读环失败：{error}"))?;
    let tx = BuffWrite::try_new_local(write, K_RING_CAP, DefaultAllocConfig)
        .map_err(|error| format!("初始化写环失败：{error}"))?;

    let opts = BasicOpts::default();
    let delivery = match timeout(
        K_HANDSHAKE_TIMEOUT,
        HandshakeAgent::new(tx, rx).invite_async(&opts, AcceptAllEntries),
    )
    .await
    {
        Ok(Ok(delivery)) => delivery,
        Ok(Err(error)) => return Err(format!("smux 握手失败：{error}")),
        Err(_) => {
            return Err(format!(
                "smux 握手超时（{} 秒）",
                K_HANDSHAKE_TIMEOUT.as_secs()
            ));
        }
    };

    let runtime_value = abs_art_facade::default_rt_();
    let (delivery, conn_cfg) = DefaultConnCfg::<
        ClientTx,
        ClientRx,
        NoMetrics,
        DefaultPolicy,
        abs_art_facade::Runtime,
    >::new_with_rt(delivery, DefaultPolicy, runtime_value);
    let connection = MuxConnection::new(delivery, conn_cfg);
    let shared = Shared::new(connection, CoreAlloc);
    let low_level = MptpClient::<ImClientConfig>::new(shared);
    // 本 demo 不需要 cookie / 凭据 / 自动重试；空的插件管理器让 typed 入口直接工作。
    let plugins = MptpPlugins::empty();
    Ok(PluggableMptpClient::new(low_level, plugins))
}

/// Pull 读循环：过滤 `RoomEvent::Ping`，把 `RoomEvent::Message` 转发成 UI 事件。
///
/// 读循环本身不发 [`ClientEvent::Disconnected`]；结束原因通过返回值交给 worker，由 worker
/// 统一发出，保证一次连接生命周期只有一条 `Disconnected`。
async fn pull_loop_<'f, R>(
    mut flux: TypedJustFlux<'f, R, RoomEvent>,
    event_tx: mpsc::UnboundedSender<ClientEvent>,
) -> PullEnd
where
    R: TrBuffRead<u8> + TrConsumerState + 'f,
{
    let mut items = flux.pull_async().await;
    loop {
        match items.next_async().await {
            Ok(just) => match just.take() {
                RoomEvent::Message(message) => {
                    if event_tx.send(ClientEvent::Message(message)).is_err() {
                        return PullEnd::Ended;
                    }
                }
                RoomEvent::Ping => {
                    // 空闲心跳只用于服务端探测断线，UI 不显示。
                }
            },
            // 对端半关闭 / 连接断开时，denco 解码读到 EOF 会以 `Decode` 暴露；
            // 按业务语义这是流正常结束。`EndOfStream` 是显式结束路径。
            Err(StreamError::EndOfStream) | Err(StreamError::Decode(_)) => {
                return PullEnd::Ended;
            }
            Err(StreamError::Transport(detail)) => return PullEnd::Transport(detail),
            Err(StreamError::Cancelled) => return PullEnd::Ended,
            Err(error) => return PullEnd::Transport(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests_ {
    use im_protocol::ChatMessage;
    use rpc_core_v1::{
        codec_::{K_BODY_FORMAT, K_BODY_MESSAGE},
        x_deps::{
            abs_buff::{SliceBuffRead, SliceBuffWrite, buffer::TrProducerState},
            abs_denco::{driver::buffex::XtBuffWriteEncode, message::TrEncode},
            mp_denco::message::MpEncoder,
        },
    };

    use super::*;

    /// 把若干 `RoomEvent` 依次编码进一段字节。
    async fn encode_events_(events: &[RoomEvent]) -> Vec<u8> {
        let mut storage = vec![0u8; 8192usize];
        let used = {
            let mut sink = SliceBuffWrite::new(storage.as_mut_slice());
            for event in events {
                let mut encoder = MpEncoder::new(
                    TrEncode::encoder_with_ctx(event, K_BODY_MESSAGE),
                    K_BODY_FORMAT,
                );
                sink.encode_async::<_, RoomEvent>(&mut encoder)
                    .may_cancel_with(NonCancellableToken::new())
                    .await
                    .expect("编码 RoomEvent");
            }
            let left = sink.producer_state().expect("切片写端恒有状态").0;
            8192usize - left
        };
        storage.truncate(used);
        storage
    }

    /// 测试 Pull 读循环过滤 Ping 并按顺序转发 Message。
    /// Test that the Pull loop filters Ping and forwards Message events in order.
    ///
    /// - 手段：把 `Ping`、`Message(a)`、`Ping`、`Message(b)` 编码进内存字节流，构造
    ///   `TypedJustFlux` 后运行 `pull_loop_`，收集事件通道内容。
    /// - 判断：循环返回 `Ended`；事件恰为两条消息且顺序为 a、b，没有 Ping 对应的事件，
    ///   也没有 `Disconnected`。
    ///
    /// - Means: encode `Ping`, `Message(a)`, `Ping`, `Message(b)` into an in-memory byte
    ///   stream, run `pull_loop_` over a `TypedJustFlux`, and collect the event channel.
    /// - Verdict: the loop returns `Ended`; exactly the two messages arrive in order a, b,
    ///   with no event for `Ping` and no `Disconnected`.
    #[tokio::test]
    async fn pull_loop_filters_ping_and_forwards_messages_() {
        let first = ChatMessage {
            seq: 1u64,
            sender: "alice".to_string(),
            text: "hello".to_string(),
            timestamp_ms: 1000u64,
        };
        let second = ChatMessage {
            seq: 2u64,
            sender: "bob".to_string(),
            text: "world".to_string(),
            timestamp_ms: 2000u64,
        };
        let bytes = encode_events_(&[
            RoomEvent::Ping,
            RoomEvent::Message(first.clone()),
            RoomEvent::Ping,
            RoomEvent::Message(second.clone()),
        ])
        .await;

        let flux = TypedJustFlux::<_, RoomEvent>::new(SliceBuffRead::new(bytes.as_slice()));
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let end = pull_loop_(flux, event_tx).await;
        assert!(matches!(end, PullEnd::Ended), "读到 EOF 应返回 Ended");

        let mut events = Vec::new();
        while let Ok(event) = event_rx.try_recv() {
            events.push(event);
        }
        assert_eq!(
            events,
            vec![ClientEvent::Message(first), ClientEvent::Message(second),],
            "只应转发两条 Message，且顺序不变"
        );
    }

    /// 测试空的 Pull 流按正常结束处理且不产生任何事件。
    /// Test that an empty Pull stream ends normally and yields no events.
    ///
    /// - 手段：用空字节切片构造 `TypedJustFlux` 并运行 `pull_loop_`。
    /// - 判断：返回 `Ended`，事件通道里没有任何事件。
    ///
    /// - Means: build a `TypedJustFlux` over an empty byte slice and run `pull_loop_`.
    /// - Verdict: it returns `Ended` and the event channel stays empty.
    #[tokio::test]
    async fn pull_loop_empty_stream_ends_() {
        let bytes: Vec<u8> = Vec::new();
        let flux = TypedJustFlux::<_, RoomEvent>::new(SliceBuffRead::new(bytes.as_slice()));
        let (event_tx, mut event_rx) = mpsc::unbounded_channel();
        let end = pull_loop_(flux, event_tx).await;
        assert!(matches!(end, PullEnd::Ended), "空流应返回 Ended");
        assert!(event_rx.try_recv().is_err(), "空流不应产生事件");
    }
}
