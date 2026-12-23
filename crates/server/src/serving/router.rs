//! 每连接 MPTP router 装配：公开认证服务、受保护 controller、按频道的 Pull/Push 端点。
//!
//! 装配顺序是权限边界的一部分：
//!
//! 1. 根 404 在 router 构造时绑定；
//! 2. 公开的 `Call im/v1/auth`（注册/登录）在**组默认元数据之前**绑定，因此不带
//!    `RequireAuth`；
//! 3. 调用 `with_group_metadata(RequireAuth::new(&["user"]))` 后绑定的全部端点（account、
//!    rooms/channels controller、频道 Pull/Push）自动继承 `RequireAuth`；
//! 4. `AuthMiddleware` 验证 `Authorization` 头并写入 `AuthIdentity`；`RoomsController`
//!    声明的 `TypeCheckMiddleware_` 会被追加到同一条共享管线。
//!
//! # `router`: per-connection MPTP router assembly
//!
//! Public auth endpoints are bound before the router's group metadata; every endpoint bound
//! after inherits `RequireAuth` and is guarded by `AuthMiddleware`.

use std::sync::Arc;

use abs_mm::CoreAlloc;
use im_protocol::{
    K_CHANNEL_EVENTS_PATTERN, K_CHANNEL_MESSAGES_PATTERN, channel_events_info,
    channel_messages_info,
};
use mm_ptr::Shared;
use mptp_serving::auth::{AuthCredentials, AuthDecision, AuthMiddleware, SyncVerifier};
use mptp_serving::{
    AppServices, DefaultBump, Endpoint, MethodSet, RadixRouter, RequireAuth,
    TrEndpointHandlerBumpExt,
};

use crate::serving::handlers::{
    ChannelEventsHandler_, PushMessagesHandler_, channel_events_endpoint_info_,
    channel_messages_endpoint_info_,
};
use crate::{
    ServerBump,
    auth::{hash_token_, identity_for_user_, unix_ms_},
    error::ImServerError,
};
use crate::{
    serving::{
        AccountController, AuthServiceImpl, FallbackHandler_, RoomsController, types::ServerCfg,
    },
    state::AppState,
};

/// 装配一条连接的 MPTP router。
///
/// 公开端点：
/// - `Call im/v1/auth`：注册与登录；
///
/// 受保护端点（`RequireAuth` scope = `user`）：
/// - `View/Post im/v1/account`：当前用户与注销；
/// - `View/Post/Drop im/v1/rooms...`：房间与频道资源；
/// - `Pull im/v1/rooms/{room_id}/channels/{channel_id}/events`：文字频道事件流；
/// - `Push im/v1/rooms/{room_id}/channels/{channel_id}/messages`：文字频道消息发送流。
pub(crate) fn build_router_(
    app_services_: Arc<AppServices<DefaultBump>, DefaultBump>,
    state_: AppState,
    bump_: ServerBump,
) -> Result<RadixRouter<ServerCfg>, ImServerError> {
    let connection_services_ = AppServices::new_connection_in(&app_services_, bump_.clone());
    let root_: Arc<dyn TrEndpointHandlerBumpExt<ServerCfg>, DefaultBump> =
        Arc::new_in(FallbackHandler_, bump_.clone());
    let router_ = RadixRouter::<ServerCfg>::new_in(root_, connection_services_, bump_.clone());
    let router_ = router_.with_error_hook(|err_| eprintln!("[im_server] 请求处理错误：{err_}"));

    // 1. 公开认证服务：必须在组默认元数据之前绑定。
    let auth_service_ = Shared::new(
        AuthServiceImpl::<ServerBump>::new_(state_.clone(), bump_.clone()),
        CoreAlloc,
    );
    let router_ =
        crate::serving::auth_service::__rpc_impl_of_AuthServiceImpl_via_AuthSvc::install_into(
            router_,
            auth_service_,
        )
        .map_err(|err_| ImServerError::router_build_(format!("安装认证服务失败：{err_:?}")))?;

    // 2. 此后绑定的端点全部继承 RequireAuth。
    let router_ = router_.with_group_metadata(RequireAuth::new(&["user"]));
    let sessions_ = state_.sessions_.clone();
    let verifier_ = SyncVerifier::new(
        move |credentials_: &AuthCredentials<DefaultBump>| -> AuthDecision {
            let Ok(token_) = core::str::from_utf8(credentials_.token()) else {
                return AuthDecision::Invalid;
            };
            let token_hash_ = hash_token_(token_);
            let now_ms_ = unix_ms_();
            let cache_ = sessions_
                .read()
                .unwrap_or_else(|poisoned_| poisoned_.into_inner());
            match cache_.verify_(&token_hash_, now_ms_) {
                Some(user_id_) => AuthDecision::Authenticated(identity_for_user_(user_id_)),
                None => AuthDecision::Invalid,
            }
        },
    );
    let router_ = router_.use_middleware(AuthMiddleware::new(verifier_));

    // 3. 受保护的账号与房间/频道 controller。
    let account_controller_ = Shared::new(
        AccountController::<ServerBump>::new_(state_.clone(), bump_.clone()),
        CoreAlloc,
    );
    let router_ = crate::serving::account::__rpc_controller_AccountController::install_into(
        router_,
        account_controller_,
    )
    .map_err(|err_| ImServerError::router_build_(format!("安装账号 controller 失败：{err_:?}")))?;
    let rooms_controller_ = Shared::new(
        RoomsController::<ServerBump>::new_(state_.clone(), bump_.clone()),
        CoreAlloc,
    );
    let router_ = <RoomsController<ServerBump> as mptp_serving::TrController<
        ServerCfg,
        ServerBump,
    >>::install_into(router_, rooms_controller_)
    .map_err(|err_| ImServerError::router_build_(format!("安装房间 controller 失败：{err_:?}")))?;

    // 4. 按频道的 Pull / Push 端点。
    let router_ = router_
        .bind_endpoint(
            Endpoint::new(
                K_CHANNEL_EVENTS_PATTERN,
                MethodSet::PULL,
                Arc::new_in(ChannelEventsHandler_, bump_.clone()),
            )
            .with_metadata(channel_events_info::<ServerBump>())
            .with_metadata(channel_events_endpoint_info_()),
        )
        .map_err(|err_| {
            ImServerError::router_build_(format!("绑定频道 Pull 端点失败：{err_:?}"))
        })?;
    let router_ = router_
        .bind_endpoint(
            Endpoint::new(
                K_CHANNEL_MESSAGES_PATTERN,
                MethodSet::PUSH,
                Arc::new_in(PushMessagesHandler_, bump_.clone()),
            )
            .with_metadata(channel_messages_info::<ServerBump>())
            .with_metadata(channel_messages_endpoint_info_()),
        )
        .map_err(|err_| {
            ImServerError::router_build_(format!("绑定频道 Push 端点失败：{err_:?}"))
        })?;
    Ok(router_)
}
