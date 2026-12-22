//! `im_client`：MPTP IM demo 的 headless 客户端与 UI 网络层。
//!
//! 本 crate 不依赖任何 UI 框架：它在一条独立的操作系统线程上运行 tokio 单线程运行时与
//! `abs_art` 的线程本地 `LocalSet`，通过真实 TCP + smux 连接到 `im_server`，然后用
//! `#[rpc]` 宏生成的 `ChatService` Call 代理发送消息、用 typed Pull 流接收房间广播。
//!
//! # 线程与通道模型
//!
//! ```text
//! UI 线程                             后台连接线程（tokio current_thread + LocalSet）
//!   │  ChatConnection::send_text  ──▶  command_rx ──▶ ChatService Call（ClientProxy）
//!   │  ChatEvents / receiver      ◀──  event_tx   ◀── Pull 流（TypedJustFlux）
//! ```
//!
//! - [`start`] 只做参数校验并启动后台线程，立即返回 [`ChatConnection`] 与 [`ChatEvents`]；
//!   建连、握手与开流都在后台线程完成，失败通过 [`ClientEvent::Error`] 与
//!   [`ClientEvent::Disconnected`] 通知 UI。
//! - [`ChatConnection`] 内部持命令通道发送端；[`Drop`] 时发送关闭命令，后台线程收尾、
//!   中止 Pull 任务并释放 smux 连接。一条消息的发送通过宏生成的 `ClientProxy` 发起一次
//!   `CALL /im/v1/chat`，服务端写入 PEBB 后由 Pull 流广播给所有订阅者。
//! - [`ChatEvents::into_receiver`] 交出的 `tokio::sync::mpsc::UnboundedReceiver` 与具体执行器
//!   无关，UI 可以在自己的 `spawn` 任务里直接 `.recv().await`。
//!
//! 本 crate 刻意不暴露任何公共 `async fn`，因此不涉及 `gen_mcf2` 的公共异步约定；所有异步
//! 流程都封闭在后台线程内部。
//!
//! # Examples
//!
//! ```no_run
//! use im_client::{start, ClientEvent};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let (connection, events) = start("10.0.2.2:7777".to_string(), "android".to_string())?;
//! let mut receiver = events.into_receiver();
//! connection.send_text("hello")?;
//! // UI 任务里：
//! // while let Some(event) = receiver.recv().await {
//! //     match event { ClientEvent::Message(message) => { /* 显示消息 */ } _ => {} }
//! // }
//! # let _ = (receiver, ClientEvent::Connected);
//! # Ok(())
//! # }
//! ```

mod connection_;
mod error_;
mod event_;
mod worker_;

pub use connection_::{ChatConnection, ChatEvents, start};
pub use error_::{SendError, StartError};
pub use event_::ClientEvent;
