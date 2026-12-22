//! 每连接 MPTP router 装配：根 404、类型头中间件与两个房间端点。
//!
//! `AppServices` 由调用方传入并在连接间共享（承载 [`ChatHub`](crate::room::ChatHub)）；
//! `ConnectionServices` 每连接通过 `AppServices::new_connection_in` 新建；端点 handler、
//! 中间件与 router 内部集合都使用 `mptp_serving` 约定的 `DefaultBump`。
//!
//! # `router`: per-connection MPTP router assembly
//!
//! `AppServices` (holding the shared `ChatHub`) is shared across connections while
//! `ConnectionServices` is created per connection; all handlers and router collections use
//! the `DefaultBump` allocator convention from `mptp_serving`.

use std::sync::Arc;

use im_protocol::{K_ROOM_MESSAGES_PATTERN, chat_push_info};
use mptp_serving::{
    AppServices, DefaultBump, Endpoint, MethodSet, RadixRouter, TrEndpointHandlerBumpExt,
};
use rpc_core_v1::x_deps::{abs_mm::CoreAlloc, mm_ptr::Shared};

use crate::error::ImServerError;
use crate::room::ChatHub;
use crate::serving::handlers::push_endpoint_info_;
use crate::serving::types::{ServerCfg, request_bump_};
use crate::serving::{
    ChatServiceImpl, FallbackHandler_, PushMessagesHandler_, RoomEventsController,
    TypeCheckMiddleware_,
};

/// 装配一条连接的 MPTP router。
///
/// 端点：
/// - `Pull im/v1/rooms/{room}/events`（元信息 `RpcDataTypeInfo` = [`chat_pull_info`]）；
/// - `Push im/v1/rooms/{room}/messages`（元信息 `RpcDataTypeInfo` = [`chat_push_info`]）。
///
/// 根 handler 回 404 无体；类型头中间件在端点 handler 之前短路 400 / 406。
pub(crate) fn build_router_(
    app_services_: Arc<AppServices<DefaultBump>, DefaultBump>,
) -> Result<RadixRouter<ServerCfg>, ImServerError> {
    let bump_ = request_bump_()?;
    let connection_services_ = AppServices::new_connection_in(&app_services_, bump_.clone());
    let root_: Arc<dyn TrEndpointHandlerBumpExt<ServerCfg>, DefaultBump> =
        Arc::new_in(FallbackHandler_, bump_.clone());
    let router_ = RadixRouter::<ServerCfg>::new_in(root_, connection_services_, bump_.clone());
    let router_ = router_
        .use_middleware(TypeCheckMiddleware_)
        .with_error_hook(|err| eprintln!("[im_server] 请求处理错误：{err}"));
    let hub_ = app_services_
        .get::<ChatHub>()
        .cloned()
        .ok_or_else(|| ImServerError::router_build_("应用作用域缺少 ChatHub"))?;
    let router_ = router_
        .bind_endpoint(
            Endpoint::new(
                K_ROOM_MESSAGES_PATTERN,
                MethodSet::PUSH,
                Arc::new_in(PushMessagesHandler_, bump_.clone()),
            )
            .with_metadata(push_endpoint_info_())
            .with_metadata(chat_push_info()),
        )
        .map_err(|err| ImServerError::router_build_(format!("绑定 Push 端点失败：{err:?}")))?;
    let controller_ = Shared::new(RoomEventsController::new_(hub_.clone()), CoreAlloc);
    let router_ = crate::serving::room_events::__rpc_controller_RoomEventsController::install_into(
        router_,
        controller_,
    )
    .map_err(|err| ImServerError::router_build_(format!("安装 Pull controller 失败：{err:?}")))?;
    let service_ = Shared::new(ChatServiceImpl::new_(hub_), CoreAlloc);
    let router_ =
        crate::serving::chat_service::__rpc_impl_of_ChatServiceImpl_via_ChatSvc::install_into(
            router_, service_,
        )
        .map_err(|err| ImServerError::router_build_(format!("安装 Call service 失败：{err:?}")))?;
    Ok(router_)
}
