//! 类型头校验中间件：进入 handler 前按端点元数据校验请求类型头。
//!
//! 中间件只读 `endpoint.metadata()` 中的 [`RpcDataTypeInfo`]：
//!
//! - 端点没挂类型元信息时直接放行；
//! - 挂了则调用 `validate_request_types` 按方法校验 `Body_Type` / `Data_Type_Id` /
//!   `Accept`；失败时返回 `Some(rejection.status())`，由管线在 handler 之前写无体
//!   400 / 406。
//!
//! # `middleware`: type-header validation before handlers
//!
//! The middleware reads `RpcDataTypeInfo` from endpoint metadata and calls
//! `validate_request_types`; a rejection short-circuits the pipeline with the rejection's
//! status (400 / 406) before the handler runs.

use mptp_serving::{Endpoint, MiddlewareFuture, MptpContext, NextFn, TrMiddleware, bump_future_};
use rpc_core_v1::{serving::RpcDataTypeInfo, stream::validate_request_types};

use crate::serving::types::ServerCfg;

/// 类型头校验中间件。
///
/// 它不写回复体，只把拒绝状态交回管线；成功时调用 `next` 把控制权交给下一环。
pub(crate) struct TypeCheckMiddleware_;

impl TrMiddleware<ServerCfg> for TypeCheckMiddleware_ {
    fn call<'x, 'f>(
        &'x self,
        endpoint_: &'x Endpoint<ServerCfg>,
        ctx_: &'x mut MptpContext<'f, ServerCfg>,
        next_: &'x mut NextFn<'x, 'f, ServerCfg>,
    ) -> MiddlewareFuture<'x>
    where
        'f: 'x,
    {
        let bump_ = ctx_.bump_clone();
        let method_ = ctx_.method();
        let headers_ = ctx_.headers();
        let info_ = endpoint_.metadata().get::<RpcDataTypeInfo>().copied();
        if let Some(info_) = info_ {
            match validate_request_types(method_, headers_, &info_) {
                Ok(()) => {}
                Err(rejection_) => {
                    let status_ = rejection_.status();
                    // Pull 缺 Accept / 错类型等会落到 400 / 406；这里只短路状态，无体回复
                    // 由 `Pipeline::run` 统一写出，handler 不会运行。
                    return bump_future_(bump_, async move { Ok(Some(status_)) });
                }
            }
        }
        bump_future_(bump_, async move { next_(ctx_).await })
    }
}
