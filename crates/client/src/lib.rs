//! `im_client`：MPTP IM demo 的 headless 客户端与 UI 网络层。
//!
//! 本 crate 不依赖任何 UI 框架：它在一条独立的操作系统线程上运行 compio 单线程运行时，
//! 通过 `abs_art` 的运行时抽象取本地作用域，用真实 TCP + smux 连接到 `im_server`；
//! 需要时可用 [`start_with_options`] 与 [`Socks5Proxy`] 让连接先经 SOCKS5 代理：
//!
//! - 认证：`CALL /im/v1/auth` 的注册/登录；token 通过自定义凭据插件注入 `Authorization`
//!   头；
//! - 房间/频道：通过 `rpc_core_v1::client::call_endpoint_with_owned_location_async` 调用
//!   服务端 controller；
//! - 消息：每个被监听的文字频道各有一条 `Pull` 事件流与一条 `Push` 发送流。
//!
//! # 线程与通道模型
//!
//! ```text
//! UI 线程（nsh engine）                后台连接线程（compio 运行时）
//!   │  ChatConnection::login  ──▶  command_rx（mpmc-chan）──▶ 认证 / 房间 / 频道操作
//!   │  ChatConnection::watch_channel                       ──▶ Pull/Push 本地任务
//!   │  ChatConnection::send_message                        ──▶ Push 请求 suffix
//!   │  EventReceiver.recv_async ◀── event_tx ◀── 频道消息与操作结果
//! ```
//!
//! - [`start`] 只做参数校验并启动后台线程，立即返回 [`ChatConnection`] 与 [`ChatEvents`]；
//! - [`ChatConnection`] 的所有方法都是非阻塞提交，结果通过 [`ChatEvents`] 异步通知；
//! - [`ChatEvents::into_receiver`] 交出 `mpmc_chan::Receiver<ClientEvent>`，可在 nsh 的
//!   `spawn` 任务里直接 `.recv_async().await`；
//! - 本 crate 不暴露自己的公共 `async fn`（事件接收端的方法来自 `mpmc-chan`）。
//!
//! # Examples
//!
//! ```no_run
//! use im_client::{ClientEvent, start};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (connection, events) = start("10.0.2.2:7777".to_string())?;
//! let mut receiver = events.into_receiver();
//! connection.login("alice", "password123")?;
//! // UI 任务里：
//! // while let Ok(event) = receiver.recv_async().await {
//! //     match event { ClientEvent::Message(message) => { /* 显示消息 */ } _ => {} }
//! // }
//! # let _ = (&mut receiver, ClientEvent::Connected);
//! # Ok(())
//! # }
//! ```

mod connection_;
mod error_;
mod event_;
mod proxy_;
mod queue_;
mod socks5_;
mod token_;
mod worker_;

/// 客户端协议 DTO 默认使用的 arena（`PluggableMptpClient` 的 B 类型）。
pub type ClientBump = mptp_smux::DefaultBump;

pub use connection_::{ChatConnection, ChatEvents, start, start_with_options};
pub use error_::{SendError, StartError};
pub use event_::ClientEvent;
pub use proxy_::{Socks5Proxy, StartOptions};
pub use queue_::EventReceiver;
