//! MPTP 服务端装配：连接类型、中间件、端点 handler、router 与 TCP 监听循环。
//!
//! 本模块只做导出层级；具体实现分在：
//!
//! - [`types`]：服务端配置类型别名与请求级 bump；
//! - [`middleware`]：按端点元数据校验类型头的中间件；
//! - [`chat_service`]：`#[rpc(impl_of(ChatSvc))]` 的 Call 服务实现；
//! - [`room_events`]：`#[rpc(controller)]` 的 Pull controller；
//! - [`rooms`]：`#[rpc(controller, middleware)]` 的 View/Post/Drop/Head 房间 controller；
//! - [`handlers`]：手写 Push 端点与根 404 handler；
//! - [`router`]：每连接 router 装配；
//! - [`transport`]：tokio TCP + smux 连接、LocalSet 并发与 [`run_main`]。
//!
//! # `serving`: MPTP endpoint assembly
//!
//! This module only re-exports; the macro-generated Call service and Pull controller, the
//! hand-written Push handler, the type-header middleware, the per-connection router and the
//! tokio TCP + smux transport live in the submodules.

mod chat_service;
mod handlers;
mod middleware;
mod room_events;
mod rooms;
mod router;
mod transport;
mod types;

pub(crate) use chat_service::ChatServiceImpl;
pub(crate) use handlers::{FallbackHandler_, PushMessagesHandler_};
pub(crate) use middleware::TypeCheckMiddleware_;
pub(crate) use room_events::RoomEventsController;
pub(crate) use rooms::RoomsController;
pub(crate) use router::build_router_;
pub use transport::run_main;
