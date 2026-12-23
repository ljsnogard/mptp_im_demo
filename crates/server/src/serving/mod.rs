//! MPTP 服务端装配：中间件、认证服务、账号/房间/频道 controller、频道 Pull/Push 与 router。
//!
//! 本模块只做导出层级；具体实现分在：
//!
//! - [`types`]：服务端配置类型别名与请求级 bump；
//! - [`errors`]：业务错误到状态码的映射；
//! - [`middleware`]：按端点元数据校验类型头的中间件；
//! - [`auth_service`]：`#[rpc(impl_of(AuthSvc))]` 的注册/登录 Call 服务；
//! - [`account`]：受保护的账号 controller；
//! - [`rooms`]：房间与频道 controller；
//! - [`handlers`]：频道 Pull/Push 与根 404 的处理器；
//! - [`router`]：每连接 router 装配；
//! - [`transport`]：compio TCP + smux 连接与 [`run_main`]。
//!
//! # `serving`: MPTP endpoint assembly
//!
//! This module only re-exports; the macro-generated services/controllers, hand-written
//! channel stream handlers, per-connection router and compio transport live in submodules.

mod account;
mod auth_service;
mod dto;
mod errors;
mod handlers;
mod middleware;
mod rooms;
mod router;
mod transport;
pub(crate) mod types;

pub(crate) use account::AccountController;
pub(crate) use auth_service::AuthServiceImpl;
pub(crate) use errors::ApiError;
pub(crate) use handlers::FallbackHandler_;
pub(crate) use middleware::TypeCheckMiddleware_;
pub(crate) use rooms::RoomsController;
pub(crate) use router::build_router_;
pub use transport::run_main;
