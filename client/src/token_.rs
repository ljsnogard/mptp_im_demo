//! 会话 token 插件：把登录得到的 token 注入每个请求的 `Authorization` 头。
//!
//! `mptp_rpc` 的插件系统把「凭据如何附带」抽象成 `TrMptpCredentialsPlugin`。本项目不
//! 使用 cookie，而是使用 `Authorization: <token>`（原始 token，无 `Bearer` 前缀）；本
//! 模块实现一个最小的凭据插件并与后台线程共享同一个 token 句柄。
//!
//! # `token_`: an Authorization-header credential plugin
//!
//! A minimal `TrMptpCredentialsPlugin` that injects the raw session token into the
//! `Authorization` header of every request.

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use abs_cancel::TrMayCancel;
use abs_mptp::spec::{
    HeaderKeyRef, HeaderValueRef, Status, StdHeaderKey, TrHeaders, TrHeadersMut,
};
use mptp_client::plugins::{MptpRequestMeta, TrMptpCredentialsPlugin};
use mptp_client::{MptpPlugins, NoAttemptPolicy, NoCookies};
use mptp_wire::auth::AuthChallenge;

/// 凭据插件的错误类型。
#[derive(Debug)]
pub(crate) struct TokenError;

impl fmt::Display for TokenError {
    fn fmt(&self, f_: &mut fmt::Formatter<'_>) -> fmt::Result {
        f_.write_str("当前不支持自动获取认证 token")
    }
}

impl std::error::Error for TokenError {}

/// token 与凭据 epoch 的共享状态。
#[derive(Debug, Default)]
struct TokenState_ {
    /// 当前会话 token；未认证时为 `None`。
    token_: RwLock<Option<String>>,

    /// 凭据版本；每次 token 变化递增。
    epoch_: AtomicU64,
}

/// 后台线程与 UI 共享的 token 句柄。
#[derive(Clone, Debug)]
pub(crate) struct TokenHandle {
    /// 共享状态。
    state_: Arc<TokenState_>,
}

impl TokenHandle {
    /// 构造一个未认证的句柄。
    pub(crate) fn new_() -> Self {
        TokenHandle {
            state_: Arc::new(TokenState_::default()),
        }
    }

    /// 设置或清除当前 token。
    pub(crate) fn set_token_(&self, token_: Option<String>) {
        if let Ok(mut guard_) = self.state_.token_.write() {
            *guard_ = token_;
        }
        self.state_.epoch_.fetch_add(1u64, Ordering::AcqRel);
    }

    /// 读取当前 token（测试与日志使用）。
    #[cfg(test)]
    pub(crate) fn token_(&self) -> Option<String> {
        self.state_
            .token_
            .read()
            .ok()
            .and_then(|guard_| guard_.clone())
    }
}

/// 把 [`TokenHandle`] 的 token 写进请求头的凭据插件。
pub(crate) struct TokenCredentials {
    /// 共享状态。
    state_: Arc<TokenState_>,
}

impl TokenCredentials {
    /// 由共享句柄构造插件（只共享状态，不拥有句柄本身）。
    pub(crate) fn new_(handle_: TokenHandle) -> Self {
        TokenCredentials {
            state_: handle_.state_,
        }
    }
}

impl TrMptpCredentialsPlugin for TokenCredentials {
    type Challenge = AuthChallenge<std::alloc::Global>;
    type Error = TokenError;

    fn epoch(&self) -> u64 {
        self.state_.epoch_.load(Ordering::Acquire)
    }

    fn prepare_request_async<'f, H>(
        &'f self,
        _request: &'f MptpRequestMeta<'_>,
        headers: &'f mut H,
    ) -> impl TrMayCancel<'f, MayCancelOutput = Result<(), Self::Error>> + 'f
    where
        H: TrHeadersMut + ?Sized,
    {
        if let Ok(guard_) = self.state_.token_.read()
            && let Some(token_) = guard_.as_deref()
        {
            let _ = headers.set_header(
                HeaderKeyRef::from(StdHeaderKey::Authorization),
                HeaderValueRef::Text(token_),
            );
        }
        core::future::ready(Ok(()))
    }

    fn observe_response<H>(
        &self,
        _request: &MptpRequestMeta<'_>,
        _status: Status,
        _headers: &H,
    ) -> Option<Self::Challenge>
    where
        H: TrHeaders + ?Sized,
    {
        None
    }

    fn acquire_async<'f>(
        &'f self,
        _challenge: &'f Self::Challenge,
        _seen_epoch: u64,
    ) -> impl TrMayCancel<'f, MayCancelOutput = Result<(), Self::Error>> + 'f {
        core::future::ready(Err(TokenError))
    }
}

/// 本客户端使用的插件管理器类型。
pub(crate) type ImPlugins = MptpPlugins<NoCookies, TokenCredentials, NoAttemptPolicy>;

/// 构造本客户端使用的插件管理器。
pub(crate) fn plugins_(handle_: TokenHandle) -> ImPlugins {
    MptpPlugins::new(NoCookies, TokenCredentials::new_(handle_), NoAttemptPolicy)
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试 token 句柄的写入、清除与 epoch 递增。
    /// Test that the token handle stores, clears and bumps the epoch.
    ///
    /// - 手段：构造句柄，依次设置 token、读取、清除，并观察 epoch 与插件返回的 epoch。
    /// - 判断：读取值符合预期，epoch 每次变化递增 1，插件 epoch 与句柄一致。
    ///
    /// - Means: construct the handle, set/read/clear the token and watch the epoch.
    /// - Verdict: values match expectations, the epoch increments on each change and the
    ///   plugin reports the same epoch.
    #[test]
    fn token_handle_updates_epoch_() {
        let handle_ = TokenHandle::new_();
        let plugin_ = TokenCredentials::new_(handle_.clone());
        assert_eq!(handle_.token_(), None);
        assert_eq!(plugin_.epoch(), 0u64);

        handle_.set_token_(Some("abc".to_string()));
        assert_eq!(handle_.token_(), Some("abc".to_string()));
        assert_eq!(plugin_.epoch(), 1u64);

        handle_.set_token_(None);
        assert_eq!(handle_.token_(), None);
        assert_eq!(plugin_.epoch(), 2u64);
    }
}
