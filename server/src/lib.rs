//! MPTP IM 服务端库。
//!
//! 服务端用 `mptp_rpc`（`rpc_svc_macro` + `mptp_serving` + `mptp_smux` + `rpc_core_v1`）暴露：
//!
//! - `CALL im/v1/auth`：注册与登录（公开）；
//! - `View/Post im/v1/account...`：当前用户与注销（需认证）；
//! - `View/Post/Drop im/v1/rooms...`：房间与频道的查询、创建、加入、离开（需认证）；
//! - 每个文字频道独立的 `Pull im/v1/rooms/{room_id}/channels/{channel_id}/events`
//!   与 `Push im/v1/rooms/{room_id}/channels/{channel_id}/messages`（需认证且是房间成员）。
//!
//! 身份与房间/频道元数据由 Turso 保存（[`ServerConfig::db_path`]）；聊天记录不落盘。
//! 每个文字频道有一个独立的 `pebb_mq` PEBB：频道 actor 是唯一写者，每个 Pull 订阅者从
//! base reader 克隆出独立读端，因此不同节奏的慢读者互不影响。
//!
//! 异步运行时经 `abs_art` 抽象并默认 compio；跨任务命令与事件走 `mpmc-chan`。
//!
//! # `im_server`
//!
//! The real-product IM server exposes authentication via a macro-generated Call service
//! and room/channel resources via controllers. Turso stores users, sessions, rooms,
//! channels and memberships; every text channel owns its own PEBB broadcast buffer. The
//! async runtime is abstracted through `abs_art` (compio by default) and cross-task queues
//! use `mpmc-chan`.
//!
//! 可执行入口是 [`run_main`]；监听地址与数据库路径由 [`ServerConfig`] 描述。

#![feature(allocator_ext)]
#![feature(impl_trait_in_assoc_type)]

extern crate alloc;

mod auth;
mod channel;
mod config;
mod db;
mod directory;
mod error;
mod serving;
mod state;

/// 服务端协议 DTO 默认使用的 arena（与 `MptpContext` 的 B 同型）。
pub(crate) type ServerBump = mptp_serving::DefaultBump;

pub use config::ServerConfig;
pub use error::ImServerError;
pub use serving::run_main;
