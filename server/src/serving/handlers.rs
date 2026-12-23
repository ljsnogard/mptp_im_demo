//! 手写 MPTP 端点：频道事件 `Pull`、频道消息 `Push` 与根 404 兜底。
//!
//! 为什么手写而不是宏：`Pull` 需要在校验房间/频道/成员关系失败时返回 403/404（宏生成的
//! Pull 会在校验前先写 200）；`Push` 需要持续读取请求后缀流（宏明确不支持 Push）。
//!
//! - `Pull im/v1/rooms/{room_id}/channels/{channel_id}/events`：为订阅者申请该文字频道
//!   的独立 PEBB reader 并持续写出 `ChannelEvent`；
//! - `Push im/v1/rooms/{room_id}/channels/{channel_id}/messages`：长连接，客户端逐条写入
//!   `ChannelPost`，服务端校验成员关系后发布到频道 PEBB；客户端半关闭后回 200。
//! - 根 handler 与未知路由回 404 无体。
//!
//! # `handlers`: channel Pull/Push endpoints and the root fallback
//!
//! Pull is hand-written so authorization failures map to 403/404 before a 200 is written;
//! Push reads the request suffix stream for the lifetime of the connection.

#![allow(clippy::manual_async_fn)]

use core::future::Future;

use abs_cancel::TrMayCancel;
use abs_mptp::spec::{Status, access_method::AccessMethod};
use im_protocol::{
    ChannelPost, K_CHANNEL_EVENTS_PATTERN, K_CHANNEL_MESSAGES_PATTERN, channel_events_info,
    validate_message_text,
};
use abs_async_iter::{TrAsyncIterator, TrFlux};
use mptp_serving::{AuthIdentity, MptpContext, TrEndpointHandler};
use mptp_smux::ServeError;
use rpc_core_v1::{
    serving::{RpcEndpointInfo, typed_response, write_stream_item_async},
    stream::{StreamError, TypedJustFlux},
};

use crate::auth::user_id_from_identity_;
use crate::channel::next_event_async;
use crate::serving::types::ServerCfg;
use crate::state::AppState;

/// 端点元信息里的 namespace 值。
pub(crate) const K_ROOM_NAMESPACE: &str = "im/v1/rooms";

/// 根 handler：所有未命中路由的请求回 404 无体。
pub(crate) struct FallbackHandler_;

impl TrEndpointHandler<ServerCfg> for FallbackHandler_ {
    fn handle<'f, 'x>(
        &'x self,
        ctx_: &'x mut MptpContext<'f, ServerCfg>,
    ) -> impl Future<Output = Result<(), ServeError>> + 'x
    where
        'f: 'x,
    {
        async move {
            ctx_.session_mut()
                .response(Status::NotFound)
                .no_body_async()
                .await?;
            Ok(())
        }
    }
}

/// 从请求作用域读取并解析认证用户标识。
fn caller_id_(ctx_: &MptpContext<'_, ServerCfg>) -> Option<u64> {
    let identity_ = ctx_.request_state().get::<AuthIdentity>()?;
    user_id_from_identity_(identity_)
}

/// 从路由参数读取并解析 `u64`。
fn route_u64_(ctx_: &MptpContext<'_, ServerCfg>, key_: &str) -> Option<u64> {
    ctx_.route().get(key_)?.parse::<u64>().ok()
}

/// 读取共享状态。
fn app_state_(ctx_: &MptpContext<'_, ServerCfg>) -> Result<AppState, ServeError> {
    ctx_.app_services()
        .get::<AppState>()
        .cloned()
        .ok_or_else(|| ServeError::Target {
            detail: "应用作用域缺少 AppState".to_string(),
        })
}

/// 校验当前用户是否可访问某文字频道。
///
/// 返回 `Ok(user_id_)` 或需要写出的状态：未认证 401、房间不存在/不是文字频道 404、
/// 未加入房间 403。
fn authorize_channel_(
    state_: &AppState,
    user_id_: u64,
    room_id_: u64,
    channel_id_: u64,
) -> Result<(), Status> {
    let directory_ = state_
        .directory_
        .read()
        .unwrap_or_else(|poisoned_| poisoned_.into_inner());
    if !directory_.has_room_(room_id_) {
        return Err(Status::NotFound);
    }
    if !directory_.is_member_(room_id_, user_id_) {
        return Err(Status::Forbidden);
    }
    if !directory_.is_text_channel_in_room_(room_id_, channel_id_) {
        return Err(Status::NotFound);
    }
    Ok(())
}

/// `Pull im/v1/rooms/{room_id}/channels/{channel_id}/events` 的处理器。
pub(crate) struct ChannelEventsHandler_;

impl TrEndpointHandler<ServerCfg> for ChannelEventsHandler_ {
    fn handle<'f, 'x>(
        &'x self,
        ctx_: &'x mut MptpContext<'f, ServerCfg>,
    ) -> impl Future<Output = Result<(), ServeError>> + 'x
    where
        'f: 'x,
    {
        async move {
            let Some(user_id_) = caller_id_(ctx_) else {
                ctx_.session_mut()
                    .response(Status::Unauthorized)
                    .no_body_async()
                    .await?;
                return Ok(());
            };
            let (Some(room_id_), Some(channel_id_)) = (
                route_u64_(ctx_, "room_id"),
                route_u64_(ctx_, "channel_id"),
            ) else {
                ctx_.session_mut()
                    .response(Status::BadRequest)
                    .no_body_async()
                    .await?;
                return Ok(());
            };
            let state_ = app_state_(ctx_)?;
            if let Err(status_) = authorize_channel_(&state_, user_id_, room_id_, channel_id_) {
                ctx_.session_mut()
                    .response(status_)
                    .no_body_async()
                    .await?;
                return Ok(());
            }

            let subscription_ = state_
                .channels_
                .join_channel_async_(room_id_, channel_id_)
                .await
                .map_err(|err_| ServeError::Target {
                    detail: err_.to_string(),
                })?;
            let mut reader_ = subscription_.into_reader();
            let cancel_ = ctx_.cancel().child_token();
            let info_ = channel_events_info();
            let mut stream_ = typed_response(
                ctx_.session_mut(),
                Status::Ok,
                AccessMethod::Pull,
                &info_,
            )
            .suffix_stream_async()
            .may_cancel_with(cancel_.child_token())
            .await?;

            loop {
                match next_event_async(&mut reader_, cancel_.child_token()).await {
                    Ok(Some(event_)) => {
                        write_stream_item_async(&mut stream_, &event_).await?;
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            let _ = stream_.finish_async().await;
            Ok(())
        }
    }
}

/// 一次 `Push` 读取的结局。
enum PushOutcome_ {
    /// 请求后缀读尽，正常结束。
    Done,
    /// 某条消息不合法。
    BadRequest,
    /// 发送者已离开房间。
    Forbidden,
}

/// `Push im/v1/rooms/{room_id}/channels/{channel_id}/messages` 的处理器。
pub(crate) struct PushMessagesHandler_;

impl TrEndpointHandler<ServerCfg> for PushMessagesHandler_ {
    fn handle<'f, 'x>(
        &'x self,
        ctx_: &'x mut MptpContext<'f, ServerCfg>,
    ) -> impl Future<Output = Result<(), ServeError>> + 'x
    where
        'f: 'x,
    {
        async move {
            let Some(user_id_) = caller_id_(ctx_) else {
                ctx_.session_mut()
                    .response(Status::Unauthorized)
                    .no_body_async()
                    .await?;
                return Ok(());
            };
            let (Some(room_id_), Some(channel_id_)) = (
                route_u64_(ctx_, "room_id"),
                route_u64_(ctx_, "channel_id"),
            ) else {
                ctx_.session_mut()
                    .response(Status::BadRequest)
                    .no_body_async()
                    .await?;
                return Ok(());
            };
            let state_ = app_state_(ctx_)?;
            if let Err(status_) = authorize_channel_(&state_, user_id_, room_id_, channel_id_) {
                ctx_.session_mut()
                    .response(status_)
                    .no_body_async()
                    .await?;
                return Ok(());
            }
            let username_ = {
                let directory_ = state_
                    .directory_
                    .read()
                    .unwrap_or_else(|poisoned_| poisoned_.into_inner());
                directory_.username_(user_id_).map(str::to_string)
            };
            let Some(username_) = username_ else {
                ctx_.session_mut()
                    .response(Status::Unauthorized)
                    .no_body_async()
                    .await?;
                return Ok(());
            };

            let cancel_ = ctx_.cancel().child_token();
            // 读请求 suffix 的作用域独立成块：块结束后 `RequestSuffixRead` 对会话的借用
            // 释放，随后才能写回复。
            let outcome_ = {
                let view_ = ctx_.req_suffix_async().await?;
                let mut flux_ = TypedJustFlux::<_, ChannelPost>::new(view_);
                let mut items_ = flux_.pull_async().await;
                let mut outcome_ = PushOutcome_::Done;
                loop {
                    match items_.next_async().may_cancel_with(cancel_.child_token()).await {
                        Ok(just_) => {
                            let post_ = just_.take();
                            if validate_message_text(&post_.text).is_err() {
                                outcome_ = PushOutcome_::BadRequest;
                                break;
                            }
                            if authorize_channel_(&state_, user_id_, room_id_, channel_id_).is_err()
                            {
                                outcome_ = PushOutcome_::Forbidden;
                                break;
                            }
                            let result_ = state_
                                .channels_
                                .publish_post_async_(
                                    room_id_,
                                    channel_id_,
                                    post_,
                                    user_id_,
                                    username_.clone(),
                                )
                                .await;
                            if let Err(err_) = result_ {
                                return Err(ServeError::Target {
                                    detail: err_.to_string(),
                                });
                            }
                        }
                        // 客户端半关闭（EOF）或数据截断：按正常结束收尾。
                        Err(StreamError::Decode(_)) | Err(StreamError::EndOfStream) => break,
                        Err(err_) => {
                            return Err(ServeError::Target {
                                detail: err_.to_string(),
                            });
                        }
                    }
                }
                outcome_
            };
            let status_ = match outcome_ {
                PushOutcome_::Done => Status::Ok,
                PushOutcome_::BadRequest => Status::BadRequest,
                PushOutcome_::Forbidden => Status::Forbidden,
            };
            ctx_.session_mut()
                .response(status_)
                .no_body_async()
                .await?;
            Ok(())
        }
    }
}

/// 频道事件 `Pull` 端点的身份元信息。
pub(crate) fn channel_events_endpoint_info_() -> RpcEndpointInfo {
    RpcEndpointInfo {
        namespace: K_ROOM_NAMESPACE,
        service: "ChannelEvents",
        operation: "events",
        pattern: K_CHANNEL_EVENTS_PATTERN,
    }
}

/// 频道消息 `Push` 端点的身份元信息。
pub(crate) fn channel_messages_endpoint_info_() -> RpcEndpointInfo {
    RpcEndpointInfo {
        namespace: K_ROOM_NAMESPACE,
        service: "ChannelMessages",
        operation: "push_messages",
        pattern: K_CHANNEL_MESSAGES_PATTERN,
    }
}
