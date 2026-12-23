//! 受保护的账号 controller：`View im/v1/account` 与 `Post im/v1/account/logout`。
//!
//! 这两个端点通过 `Router` 的组默认元数据声明 `RequireAuth`，由 `AuthMiddleware` 验证
//! `Authorization` 头并把 [`AuthIdentity`] 写入请求作用域；方法用
//! `#[rpc(from = "parts")]` 提取身份，客户端不能通过请求体伪造用户标识。
//!
//! # `account`: protected account endpoints
//!
//! Both endpoints inherit `RequireAuth` from the router's group metadata. The auth
//! middleware verifies the `Authorization` header and the methods extract the
//! `AuthIdentity` from request parts.

use core::alloc::AllocatorClone;

use im_protocol::{Ack, UserInfo};
use mptp_serving::{AuthIdentity, x_deps::bumplist_alloc::TrBumpListAlloc};
use rpc_svc_macro::rpc;

use super::ApiError;
use crate::{auth::user_id_from_identity_, state::AppState};

/// 账号 controller：`B` 是服务端请求 arena 类型。
pub(crate) struct AccountController<B: TrBumpListAlloc + AllocatorClone> {
    /// 共享状态。
    state_: AppState,

    /// 构造响应 DTO 时使用的 arena 句柄。
    bump_: B,
}

impl<B: TrBumpListAlloc + AllocatorClone> AccountController<B> {
    /// 用共享状态与 arena 构造 controller。
    pub(crate) fn new_(state_: AppState, bump_: B) -> Self {
        AccountController { state_, bump_ }
    }
}

#[rpc(controller = "im/v1/account")]
impl<B: TrBumpListAlloc + AllocatorClone> AccountController<B> {
    /// `View im/v1/account`：返回当前已认证用户的信息。
    #[rpc(view = ".")]
    async fn current_user(
        &self,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<UserInfo<B>, ApiError> {
        let user_id_ = user_id_from_identity_(&caller)
            .ok_or_else(|| ApiError::Unauthorized("认证主体非法".to_string()))?;
        let directory_ = self
            .state_
            .directory_
            .read()
            .unwrap_or_else(|poisoned_| poisoned_.into_inner());
        directory_
            .user_info_(user_id_, self.bump_.clone())
            .ok_or_else(|| ApiError::Unauthorized("用户不存在".to_string()))
    }

    /// `Post im/v1/account/logout`：撤销当前用户的全部会话。
    #[rpc(post = "logout")]
    async fn logout(
        &self,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<Ack<B>, ApiError> {
        let user_id_ = user_id_from_identity_(&caller)
            .ok_or_else(|| ApiError::Unauthorized("认证主体非法".to_string()))?;
        self.state_.db_.revoke_user_sessions_(user_id_).await?;
        Ok(Ack {
            ok: true,
            _alloc: core::marker::PhantomData,
        })
    }
}
