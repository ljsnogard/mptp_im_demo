//! 真实传输装配：tokio TCP 监听 + smux 握手 + 每连接 `MptpServlet` + `LocalSet` 并发。
//!
//! 每条 TCP 连接在本地任务（`LocalScope::spawn_local`）里独立完成：
//!
//! 1. TCP 读写半边各自包成 `buffex_tokio_adapt` 的 `BuffRead` / `BuffWrite`；
//! 2. `smux_core` 的 `HandshakeAgent::listen_async` 完成握手；
//! 3. 构造 `MuxConnection` 并绑定默认服务垛口（`K_DEFAULT_SERVING_DOCK`）；
//! 4. 装配本连接 `RadixRouter`（共享 `AppServices`、独立 `ConnectionServices`）与
//!    `MptpServlet`，用 `accept_async` + `serve_session_async` 并发处理该连接上的
//!    多条子流（Pull 无限事件流与 Push 无限消息流可以同时存在）。
//!
//! 连接失败只结束该连接任务，不影响 `accept` 循环；本地任务由 `run_until` 驱动的
//! `LocalSet` 并发推进。
//!
//! # `transport`: real TCP + smux serving
//!
//! Every TCP connection runs as a local task: tokio ring halves → smux handshake →
//! `MuxConnection` → per-connection router + `MptpServlet`. Sub-streams of one connection are
//! driven concurrently via `accept_async` + `serve_session_async` so a long-lived Pull
//! stream never blocks the Push stream. A failed connection only ends its own task; the
//! accept loop keeps running.

use core::future::Future;
use core::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use buffex_tokio_adapt::{BuffRead, BuffWrite, DefaultAllocConfig};
use futures::stream::{FuturesUnordered, StreamExt};
use mptp_serving::{AppServices, DefaultBump};
use mptp_smux::{K_DEFAULT_SERVING_DOCK, serving::MptpServlet};
use rpc_core_v1::x_deps::{
    abs_art_facade::{self, TrJoinHandle, TrLocalScope, default_rt_},
    abs_smux::conn::TrConnection,
};
use smux_core::{
    connection::{DefaultConnCfg, Dock, MuxConnection},
    flow_ctrl::DefaultPolicy,
    handshake::{
        agent::{AcceptAllEntries, HandshakeAgent},
        opts::BasicOpts,
    },
    metrics::NoMetrics,
};
use tokio::net::{TcpListener, TcpStream};

use crate::config::{K_CONN_RING_CAP, K_LISTEN_RESERVE, ServerConfig};
use crate::error::ImServerError;
use crate::room::ChatHub;
use crate::serving::build_router_;
use crate::serving::types::{ServerRx, ServerTx, request_bump_};

/// 一条连接上所有活跃子流任务的集合：每个任务借用本连接任务里的 `MptpServlet`，
/// 因此带 `'a` 生命周期（不是 `'static`，不能直接投递到本地队列）。
type SessionFutures_<'a> =
    FuturesUnordered<Pin<Box<dyn Future<Output = Result<(), ImServerError>> + 'a>>>;

/// 运行 IM 服务端直到进程被终止。
///
/// 监听地址来自 [`ServerConfig`]：默认 `0.0.0.0:7777`，可用 `--bind` 或环境变量
/// `IM_BIND` 覆盖。内部构造 `current_thread` tokio 运行时，并在 `LocalSet`（经
/// `abs_art_facade` 的本地作用域）上并发处理所有连接。
///
/// # Examples
///
/// ```no_run
/// fn main() -> Result<(), im_server::ImServerError> {
///     im_server::run_main()
/// }
/// ```
///
/// # Errors
///
/// 监听地址非法、绑定失败或运行时构造失败时返回 [`ImServerError`]。
pub fn run_main() -> Result<(), ImServerError> {
    let config_ = ServerConfig::from_env_and_args(std::env::args())?;
    let runtime_ = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(ImServerError::runtime_build_)?;
    runtime_.block_on(serve_until_terminated_(config_))
}

/// 在一个已经就绪的 tokio 运行时上下文内运行服务端，直到进程被终止。
async fn serve_until_terminated_(config_: ServerConfig) -> Result<(), ImServerError> {
    // `default_rt_()` 要求调用点处于所选 tokio 运行时上下文内；`run_main` 的
    // `block_on` 已保证这一点。`local_scope()` 交出本线程的 LocalSet 作用域。
    let art_rt_ = default_rt_();
    let scope_ = art_rt_.local_scope();
    serve_async_(&scope_, config_, core::future::pending::<()>()).await
}

/// 绑定监听地址并在本地作用域上服务，直到 `shutdown_` 完成。
///
/// 这是 [`serve_until_terminated_`] 与测试共用的主体；测试可以在 `LocalScope` 的
/// `run_until` 内调用它，并用 `shutdown_` 结束服务。
async fn serve_async_<S, F>(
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
    serve_on_listener_(scope_, listener_, shutdown_).await
}

/// 在已绑定的 `TcpListener` 上服务，直到 `shutdown_` 完成。
///
/// 启动时创建房间 actor 并投递到本地任务队列，再把共享的 [`ChatHub`] 放进
/// `AppServices`；`accept` 循环为每条连接投递一个本地任务。
async fn serve_on_listener_<S, F>(
    scope_: &S,
    listener_: TcpListener,
    shutdown_: F,
) -> Result<(), ImServerError>
where
    S: TrLocalScope,
    F: Future<Output = ()>,
{
    let local_addr_ = listener_
        .local_addr()
        .map_err(|source_| ImServerError::bind_("已绑定的监听地址", source_))?;
    let (hub_, actor_) = ChatHub::new_room_()?;
    // 房间 actor 是长期本地任务：它持有 PEBB 写端，随 `ChatHub` 全部 drop 而退出。
    scope_.spawn_local(actor_.run_async_()).detach();

    let bump_ = request_bump_()?;
    let mut app_ = AppServices::new_in(bump_.clone());
    app_.insert(hub_);
    let app_services_ = Arc::new_in(app_, bump_);

    eprintln!("[im_server] 监听 {local_addr_}");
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
    tokio::pin!(shutdown_);
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown_ => {
                eprintln!("[im_server] 收到关闭信号，停止接受新连接");
                return Ok(());
            }
            accepted_ = listener_.accept() => {
                match accepted_ {
                    Ok((stream_, peer_)) => {
                        let services_ = Arc::clone(&app_services_);
                        let handle_ = scope_.spawn_local(async move {
                            if let Err(err) = serve_connection_(stream_, services_).await {
                                eprintln!("[im_server] 连接 {peer_} 结束：{err}");
                            }
                        });
                        handle_.detach();
                    }
                    Err(err) => {
                        // 单次 accept 失败（如 fd 暂时耗尽）不应终止服务；稍后重试。
                        eprintln!("[im_server] accept 失败：{err}；稍后重试");
                        tokio::time::sleep(Duration::from_millis(50u64)).await;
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
    let rx_ = BuffRead::<tokio::net::tcp::OwnedReadHalf>::try_new(
        read_half_,
        K_CONN_RING_CAP,
        DefaultAllocConfig,
    )
    .map_err(|err| ImServerError::ring_setup_(format!("{err:?}")))?;
    let tx_ = BuffWrite::<tokio::net::tcp::OwnedWriteHalf>::try_new_local(
        write_half_,
        K_CONN_RING_CAP,
        DefaultAllocConfig,
    )
    .map_err(|err| ImServerError::ring_setup_(format!("{err:?}")))?;

    let opts_ = BasicOpts::default();
    let delivery_ = HandshakeAgent::new(tx_, rx_)
        .listen_async(&opts_, AcceptAllEntries)
        .await
        .map_err(|err| ImServerError::handshake_(format!("{err:?}")))?;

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
        .map_err(|err| ImServerError::dock_bind_(format!("{err:?}")))?;

    let router_ = build_router_(app_services_)?;
    let servlet_ = MptpServlet::new(router_);
    let mut listener_ = servlet_
        .listen_async(&mut binding_, K_LISTEN_RESERVE)
        .await
        .map_err(|err| ImServerError::serve_(err.to_string()))?;

    // 同一连接上可能同时打开多条长期子流（例如 Pull 无限事件流 + Push 无限消息流）：
    // `serve_listener_async` 会 inline 处理每条子流，第一条无限流不结束就再也 accept 不到
    // 后续子流。因此这里用 `accept_async` + `serve_session_async`，把所有活跃子流放进
    // `FuturesUnordered` 在本连接任务内并发推进；多条 TCP 连接之间仍由 LocalSet 的本地
    // 任务并发推进。
    let mut sessions_: SessionFutures_<'_> = FuturesUnordered::new();
    loop {
        tokio::select! {
            accepted_ = servlet_.accept_async(&mut listener_) => {
                match accepted_ {
                    Ok(session_) => {
                        let session_future_ = async {
                            match servlet_.serve_session_async(session_).await {
                                Ok(_outcome_) => Ok(()),
                                Err(err_) => Err(ImServerError::serve_(err_.to_string())),
                            }
                        };
                        sessions_.push(Box::pin(session_future_));
                    }
                    Err(err_) => {
                        // 连接级错误：结束本连接任务；accept 循环继续服务其它连接。
                        return Err(ImServerError::serve_(err_.to_string()));
                    }
                }
            }
            Some(result_) = sessions_.next() => {
                if let Err(err_) = result_ {
                    // 单条子流的处理失败只结束该子流，不拆掉整个连接。
                    eprintln!("[im_server] 子流处理失败：{err_}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests_ {
    use core::time::Duration;

    use im_client::{ClientEvent, start};
    use im_protocol::ChatMessage;
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::*;

    /// 等待客户端下一条 `Message` 事件；跳过 `Connected`，遇到错误或断开则失败。
    async fn wait_message_(
        receiver_: &mut tokio::sync::mpsc::UnboundedReceiver<ClientEvent>,
    ) -> ChatMessage {
        loop {
            let event_ = timeout(Duration::from_secs(5u64), receiver_.recv())
                .await
                .expect("等待客户端事件超时")
                .expect("客户端事件通道已关闭");
            match event_ {
                ClientEvent::Message(message_) => return message_,
                ClientEvent::Error(detail_) => panic!("客户端报告错误：{detail_}"),
                ClientEvent::Disconnected => panic!("客户端在收到消息前断开"),
                ClientEvent::Connected => {}
            }
        }
    }

    /// 测试服务端接受裸 TCP 连接后不崩溃，且仍可继续接受后续连接并优雅关闭。
    /// Test that the server survives a bare TCP connection, keeps accepting later
    /// connections, and shuts down cleanly.
    ///
    /// - 手段：在本地作用域里绑定 `127.0.0.1:0` 启动服务循环；先建立一条不做 smux
    ///   握手的裸连接并立即关闭，再建立第二条连接，最后触发 shutdown 并等待服务任务。
    /// - 判断：两条连接都能建立（accept 循环未被第一条失败拖垮）；shutdown 后服务任务
    ///   返回 `Ok(())`。
    ///
    /// - Means: start the serving loop on `127.0.0.1:0` in a local scope; open a bare TCP
    ///   connection without smux handshake and close it, open a second connection, then
    ///   trigger shutdown and join the server task.
    /// - Verdict: both connects succeed (the first failure does not kill the accept loop)
    ///   and the server task returns `Ok(())` after shutdown.
    #[tokio::test]
    async fn accept_loop_survives_bare_connection_() {
        let art_rt_ = default_rt_();
        let scope_ = art_rt_.local_scope();
        let listener_ = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定测试端口");
        let addr_ = listener_.local_addr().expect("取得测试端口地址");

        let (shutdown_tx_, shutdown_rx_) = oneshot::channel::<()>();
        let server_scope_ = scope_.clone();
        let server_handle_ = scope_.spawn_local(async move {
            serve_on_listener_(&server_scope_, listener_, async move {
                let _ = shutdown_rx_.await;
            })
            .await
        });

        scope_
            .run_until(async move {
                // 第一条：裸 TCP 连接，不发 smux 握手；关闭后服务端握手失败并结束该连接任务。
                let first_ = TcpStream::connect(addr_).await.expect("第一次连接");
                drop(first_);
                tokio::time::sleep(Duration::from_millis(80u64)).await;

                // 第二条：accept 循环应仍然存活。
                let second_ = TcpStream::connect(addr_).await.expect("第二次连接");
                drop(second_);
                tokio::time::sleep(Duration::from_millis(80u64)).await;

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
            })
            .await;
    }

    /// 测试真实 `im_client` 通过 TCP + smux 与 `im_server` 完成 Call→Pull 双客户端广播。
    /// Test that real `im_client` peers talk to `im_server` over TCP + smux and that a
    /// Call→Pull message is broadcast to both clients.
    ///
    /// - 手段：在本地作用域启动服务循环（监听 `127.0.0.1:0`）；用 `im_client::start`
    ///   启动 alice 并等待 `Connected`；alice 发送一条消息并等待回显；再启动 bob（join 在
    ///   第一条之后，不应收到旧消息），bob 发送第二条消息，分别等待 alice / bob 收到同一
    ///   条消息；最后关闭客户端并优雅关闭服务端。
    /// - 判断：alice 收到的第一条消息 `seq=1`、发送者与正文正确且时间戳非零；bob 收到的
    ///   消息 `seq=2` 且与 alice 收到的完全相同（bob 没有收到 `seq=1`）；服务端 shutdown
    ///   返回 `Ok(())`。
    ///
    /// - Means: start the serving loop on `127.0.0.1:0` in a local scope; start alice via
    ///   `im_client::start` and wait for `Connected`; alice sends a message via the
    ///   macro-generated `ChatService` Call proxy and waits for its Pull echo; start bob
    ///   (joining after the first message, so it must not see it), let
    ///   bob send a second message, and wait for both clients to receive it; then close the
    ///   clients and shut the server down.
    /// - Verdict: alice's first message has `seq=1`, correct sender/text and a non-zero
    ///   timestamp; bob's message has `seq=2` and equals alice's copy (bob never sees
    ///   `seq=1`); the server shutdown returns `Ok(())`.
    ///
    /// 运行：`cargo test -p im_server -- --test-threads=1`。
    /// Run with: `cargo test -p im_server -- --test-threads=1`.
    #[tokio::test]
    async fn e2e_two_clients_call_to_pull_broadcast_() {
        let art_rt_ = default_rt_();
        let scope_ = art_rt_.local_scope();
        let listener_ = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("绑定测试端口");
        let addr_ = listener_.local_addr().expect("取得测试端口地址");

        let (shutdown_tx_, shutdown_rx_) = oneshot::channel::<()>();
        let server_scope_ = scope_.clone();
        let server_handle_ = scope_.spawn_local(async move {
            serve_on_listener_(&server_scope_, listener_, async move {
                let _ = shutdown_rx_.await;
            })
            .await
        });

        let (alice_conn_, alice_events_) =
            start(addr_.to_string(), "alice".to_string()).expect("启动 alice");
        let mut alice_rx_ = alice_events_.into_receiver();

        scope_
            .run_until(async move {
                // 1. alice 建连并打开 Pull 流。
                let first_ = timeout(Duration::from_secs(5u64), alice_rx_.recv())
                    .await
                    .expect("等待 alice Connected 超时")
                    .expect("alice 事件通道已关闭");
                assert_eq!(first_, ClientEvent::Connected, "alice 应首先收到 Connected");

                // 2. alice 通过宏生成的 Call 服务发送消息；Pull 回显应带 seq=1 与正确内容。
                alice_conn_
                    .send_text("hello from alice")
                    .expect("alice 发送消息");
                let first_message_ = wait_message_(&mut alice_rx_).await;
                assert_eq!(first_message_.seq, 1u64);
                assert_eq!(first_message_.sender, "alice");
                assert_eq!(first_message_.text, "hello from alice");
                assert!(first_message_.timestamp_ms > 0u64);

                // 3. bob 在第一条消息之后加入：只应收到 join 之后的消息。
                let (bob_conn_, bob_events_) =
                    start(addr_.to_string(), "bob".to_string()).expect("启动 bob");
                let mut bob_rx_ = bob_events_.into_receiver();
                let bob_first_ = timeout(Duration::from_secs(5u64), bob_rx_.recv())
                    .await
                    .expect("等待 bob Connected 超时")
                    .expect("bob 事件通道已关闭");
                assert_eq!(
                    bob_first_,
                    ClientEvent::Connected,
                    "bob 应首先收到 Connected"
                );

                // 4. bob 发送第二条消息：alice 与 bob 都应收到 seq=2；bob 不应看到 seq=1。
                bob_conn_.send_text("hi from bob").expect("bob 发送消息");
                let bob_message_ = wait_message_(&mut bob_rx_).await;
                let alice_message_ = wait_message_(&mut alice_rx_).await;
                assert_eq!(bob_message_.seq, 2u64);
                assert_eq!(bob_message_.sender, "bob");
                assert_eq!(bob_message_.text, "hi from bob");
                assert_eq!(alice_message_, bob_message_);

                // 5. 释放客户端连接，关闭服务端并等待监听循环正常退出。
                drop(alice_conn_);
                drop(bob_conn_);
                let _ = timeout(Duration::from_secs(5u64), alice_rx_.recv()).await;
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
            })
            .await;
    }
}
