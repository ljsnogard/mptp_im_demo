//! MPTP IM demo 服务端库。
//!
//! 服务端用 `mptp_rpc`（`rpc_svc_macro` + `mptp_serving` + `mptp_smux` + `rpc_core_v1`）暴露：
//!
//! - `CALL im/v1/chat`：由协议端 `#[rpc(service)]` 与 `#[rpc(impl_of(ChatSvc))]` 生成，
//!   向默认房间发布一条聊天消息；
//! - `Pull im/v1/rooms/general/events`：由 `#[rpc(controller)]` 的 Pull controller 生成，
//!   订阅房间事件流（`RoomEvent`）；
//! - `View/Post/Drop/Head im/v1/rooms...`：由 `#[rpc(controller, middleware)]` 的房间
//!   controller 生成，覆盖 path/header/body 参数、无体回复、错误映射与共享中间件装配；
//! - `Push im/v1/rooms/{room}/messages`：保留的手写低层发布端点（`ChatPost`），主客户端
//!   路径使用上面的 Call 服务。
//!
//! 目前只支持默认房间 [`K_DEFAULT_ROOM`](im_protocol::K_DEFAULT_ROOM)（`general`），
//! 其它房间名在 Call / Push 中返回 404 语义，Pull 路由本身固定为 `general`。房间广播的
//! 数据平面是 `pebb_mq` 的 PEBB：房间 actor 是唯一的写者，每个 Pull 订阅者从 base
//! reader 克隆出独立的读端。
//!
//! # `im_server`
//!
//! The demo IM server exposes a macro-generated `CALL /im/v1/chat` service and a
//! macro-generated `Pull /im/v1/rooms/general/events` controller for the default `general`
//! room (a hand-written low-level Push endpoint is kept as an alternate publish path). Room
//! broadcast uses a PEBB: a single room actor owns the writer and every subscriber gets an
//! independent reader cloned from a base reader kept at the tail.
//!
//! 可执行入口是 [`run_main`]；监听地址由 [`ServerConfig`] 描述（默认 `0.0.0.0:7777`，
//! 可用 `--bind` 或环境变量 `IM_BIND` 覆盖）。

#![feature(allocator_ext)]
#![feature(impl_trait_in_assoc_type)]

extern crate alloc;

mod config;
mod error;
mod room;
mod serving;

pub use config::ServerConfig;
pub use error::ImServerError;
pub use serving::run_main;
