//! 服务端配置类型别名与请求级 bump 构造。
//!
//! 连接类型 = `smux_core` 的 `MuxConnection`，其收发半边是 `buffex_tokio_adapt` 的
//! `BuffWrite` / `BuffRead`（tokio TCP 的半边）；服务端配置是
//! `rpc_core_v1::ServingConfig<ServerConn>`，默认分配约定为 `CoreAlloc`。
//!
//! # `types`: server configuration aliases and request bump
//!
//! The connection type is a `smux_core` `MuxConnection` over `buffex_tokio_adapt` halves;
//! the serving config is `rpc_core_v1::ServingConfig<ServerConn>`.

use buffex_tokio_adapt::{BuffRead, BuffWrite};
use mptp_serving::{
    DefaultBump,
    x_deps::bumplist_alloc::{BigPage, BumpListAlloc, PageSize, SegregatedFit},
};
use rpc_core_v1::{ServingConfig, x_deps::abs_art_facade};
use smux_core::{
    connection::{DefaultConnCfg, MuxConnection},
    flow_ctrl::DefaultPolicy,
    metrics::NoMetrics,
};

use crate::error::ImServerError;

/// 服务端发送半边类型。
pub(crate) type ServerTx = BuffWrite<tokio::net::tcp::OwnedWriteHalf>;

/// 服务端接收半边类型。
pub(crate) type ServerRx = BuffRead<tokio::net::tcp::OwnedReadHalf>;

/// 服务端 smux 连接配置类型。
pub(crate) type ServerConnCfg =
    DefaultConnCfg<ServerTx, ServerRx, NoMetrics, DefaultPolicy, abs_art_facade::Runtime>;

/// 服务端 smux 连接类型。
pub(crate) type ServerConn = MuxConnection<ServerConnCfg>;

/// 服务端 MPTP 配置类型。
pub(crate) type ServerCfg = ServingConfig<ServerConn>;

/// 构造一份请求级 / 连接级 `DefaultBump`（`BigPage<SegregatedFit>` + 2 KiB 页）。
///
/// `mptp_serving` 约定用 `DefaultBump` 承载连接作用域、端点 handler 与每请求 future；
/// 初始化失败（极少数平台页大小不受支持）转成 [`ImServerError`]。
pub(crate) fn request_bump_() -> Result<DefaultBump, ImServerError> {
    BumpListAlloc::with_policy::<BigPage<SegregatedFit>>(std::alloc::Global, PageSize::P2K)
        .map_err(|err| ImServerError::router_build_(format!("初始化请求 bump 失败：{err:?}")))
}
