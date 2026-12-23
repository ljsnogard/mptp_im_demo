//! 认证 Call 服务：`register` 与 `login`。
//!
//! 协议端 `im_protocol::AuthService` 定义 `CALL /im/v1/auth` 的方法表；本模块用
//! `#[rpc(impl_of(AuthSvc))]` 实现。密码哈希与校验在 `abs_art` 的阻塞线程池执行，避免
//! Argon2id 阻塞 compio 的本地执行器。
//!
//! # `auth_service`: the macro-generated Call service for auth
//!
//! The protocol trait defines `CALL /im/v1/auth`. This module implements it with
//! `#[rpc(impl_of(AuthSvc))]`; Argon2id hashing runs on the runtime's blocking pool.

use core::alloc::AllocatorClone;

use abs_cancel::{TrCancellationToken, TrMayCancel};
use abs_mptp::spec::Status;
use im_protocol::{
    AuthService, AuthSvc, SessionInfo, UserInfo, validate_password, validate_username,
};
use mptp_serving::x_deps::bumplist_alloc::TrBumpListAlloc;
use rpc_core_v1::messaging::{RpcError, RpcResult};
use rpc_svc_macro::rpc;

use super::dto;
use crate::auth::{
    generate_token_, hash_password_, hash_token_, spawn_blocking_, unix_ms_, verify_password_,
};
use crate::{
    db::{DbError, session_ttl_ms_},
    state::AppState,
};

/// 认证 Call 服务实现：`B` 是服务端请求 arena 类型。
pub(crate) struct AuthServiceImpl<B: TrBumpListAlloc + AllocatorClone> {
    /// 共享状态。
    state_: AppState,

    /// 构造响应 DTO 时使用的 arena 句柄。
    bump_: B,
}

impl<B: TrBumpListAlloc + AllocatorClone> AuthServiceImpl<B> {
    /// 用共享状态与 arena 构造服务实现。
    pub(crate) fn new_(state_: AppState, bump_: B) -> Self {
        AuthServiceImpl { state_, bump_ }
    }
}

/// 把内部错误映射为业务内部错误。
fn internal_error_(detail_: impl ToString) -> RpcError {
    RpcError::Service {
        status: Status::InternalServerError,
        message: detail_.to_string(),
    }
}

/// 把数据库错误映射成注册/登录的错误状态。
fn db_error_(err_: DbError) -> RpcError {
    match err_ {
        DbError::UsernameTaken => RpcError::Service {
            status: Status::new(409u16),
            message: "用户名已被占用".to_string(),
        },
        DbError::Closed => internal_error_("数据库 actor 已关闭"),
        other_ => internal_error_(other_),
    }
}

/// `register` 的异步实现。
#[allow(clippy::needless_lifetimes)]
#[::rpc_core_v1::x_deps::gen_mcf2::gen_may_cancel_future(
    RegisterFuture,
    pub(crate),
    new(pub(crate))
)]
async fn register_future_<'f, B, K>(
    state_: &'f AppState,
    username_: String,
    password_: String,
    bump_: B,
    cancel_: K,
) -> RpcResult<SessionInfo<B>>
where
    B: TrBumpListAlloc + AllocatorClone + 'f,
    K: TrCancellationToken,
{
    let _ = cancel_;
    if let Err(message_) = validate_username(&username_) {
        return Err(RpcError::Service {
            status: Status::BadRequest,
            message: message_.to_string(),
        });
    }
    if let Err(message_) = validate_password(&password_) {
        return Err(RpcError::Service {
            status: Status::BadRequest,
            message: message_.to_string(),
        });
    }
    let password_owned_ = password_.clone();
    let password_hash_ = spawn_blocking_(move || hash_password_(&password_owned_))
        .await
        .map_err(internal_error_)?;
    let password_hash_ = password_hash_.map_err(internal_error_)?;

    let token_ = generate_token_();
    let token_hash_ = hash_token_(&token_);
    let expires_at_ms_ = unix_ms_().saturating_add(session_ttl_ms_());
    let user_ = state_
        .db_
        .register_(
            username_.clone(),
            password_hash_,
            token_hash_,
            expires_at_ms_,
        )
        .await
        .map_err(db_error_)?;
    let user_ = dto::user_info_in_(&user_, bump_.clone());
    Ok(SessionInfo {
        token: abs_str::String::from_str_in(&token_, bump_),
        user: user_,
    })
}

/// `login` 的异步实现。
#[allow(clippy::needless_lifetimes)]
#[::rpc_core_v1::x_deps::gen_mcf2::gen_may_cancel_future(LoginFuture, pub(crate), new(pub(crate)))]
async fn login_future_<'f, B, K>(
    state_: &'f AppState,
    username_: String,
    password_: String,
    bump_: B,
    cancel_: K,
) -> RpcResult<SessionInfo<B>>
where
    B: TrBumpListAlloc + AllocatorClone + 'f,
    K: TrCancellationToken,
{
    let _ = cancel_;
    let bad_credentials_ = || RpcError::Service {
        status: Status::Unauthorized,
        message: "用户名或密码错误".to_string(),
    };
    let record_ = state_
        .db_
        .lookup_user_(username_.clone())
        .await
        .map_err(db_error_)?;
    let Some(record_) = record_ else {
        return Err(bad_credentials_());
    };
    let password_owned_ = password_.clone();
    let password_hash_ = record_.password_hash_.clone();
    let valid_ = spawn_blocking_(move || verify_password_(&password_owned_, &password_hash_))
        .await
        .map_err(internal_error_)?;
    if !valid_ {
        return Err(bad_credentials_());
    }

    let token_ = generate_token_();
    let token_hash_ = hash_token_(&token_);
    let expires_at_ms_ = unix_ms_().saturating_add(session_ttl_ms_());
    state_
        .db_
        .create_session_(record_.user_id_, token_hash_, expires_at_ms_)
        .await
        .map_err(db_error_)?;
    Ok(SessionInfo {
        token: abs_str::String::from_str_in(&token_, bump_.clone()),
        user: UserInfo {
            id: record_.user_id_,
            username: abs_str::String::from_str_in(&record_.username_, bump_),
        },
    })
}

#[rpc(impl_of(AuthSvc))]
impl<B: TrBumpListAlloc + AllocatorClone> AuthService<B> for AuthServiceImpl<B> {
    fn register(
        &self,
        username: String,
        password: String,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<SessionInfo<B>>> {
        RegisterFutureAsync::new(&self.state_, username, password, self.bump_.clone())
    }

    fn login(
        &self,
        username: String,
        password: String,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<SessionInfo<B>>> {
        LoginFutureAsync::new(&self.state_, username, password, self.bump_.clone())
    }
}
