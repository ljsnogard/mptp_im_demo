//! 手写 MPTP 端点 handler：低层 Push 聊天消息与根 404 兜底。
//!
//! - `Push im/v1/rooms/{room}/messages`：只接受 `room == general`；逐项读取请求 suffix
//!   的 `ChatPost`，校验大小后交给 [`ChatHub`] 发布；读尽后回 200 无体；超过大小上限
//!   时回 413 无体。主客户端路径改用宏生成的 `ChatService` Call；该端点作为低层发布
//!   路径保留。
//! - 根 handler 与未知房间回 404 无体。
//! - Pull 房间事件流已迁移到 [`super::room_events`] 的 `#[rpc(controller)]` controller。
//!
//! # `handlers`: Push endpoint and the root fallback
//!
//! The low-level Push endpoint only accepts the `general` room; other room names answer
//! 404 with no body. Push consumes `ChatPost` items from the request suffix and answers 200
//! with no body once exhausted. The main client path uses the macro-generated `ChatService`
//! Call; Pull has moved to the `#[rpc(controller)]` controller in [`super::room_events`].

// 与 `mptp_serving` 作者 trait 的示例一致：保留显式的 `impl Future` 返回形状，而不是把
// `handle` 写成 `async fn`，以便清晰展示「trait 返回任意 Future」的约定。
#![allow(clippy::manual_async_fn)]

use core::future::Future;

use im_protocol::{ChatPost, K_DEFAULT_ROOM, K_ROOM_MESSAGES_PATTERN};
use mptp_serving::{MptpContext, TrEndpointHandler};
use mptp_smux::ServeError;
use rpc_core_v1::{
    serving::RpcEndpointInfo,
    stream::{StreamError, TypedJustFlux},
    x_deps::{
        abs_async_iter::{TrAsyncIterator, TrFlux},
        abs_mptp::spec::Status,
    },
};

use crate::config::{K_MAX_POST_SENDER_BYTES, K_MAX_POST_TEXT_BYTES};
use crate::room::ChatHub;

/// 消息超过大小上限时返回的状态码（HTTP 413 语义）。
const K_STATUS_PAYLOAD_TOO_LARGE: Status = Status::new(413u16);

/// 端点元信息里的 namespace 值。
pub(crate) const K_ROOM_NAMESPACE: &str = "im/v1";

/// 端点元信息里的 service 值（房间消息发布）。
pub(crate) const K_ROOM_SERVICE_PUSH: &str = "rooms";

/// 根 handler：所有未命中路由的请求回 404 无体。
pub(crate) struct FallbackHandler_;

impl TrEndpointHandler<crate::serving::types::ServerCfg> for FallbackHandler_ {
    fn handle<'f, 'x>(
        &'x self,
        ctx_: &'x mut MptpContext<'f, crate::serving::types::ServerCfg>,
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

/// Push `im/v1/rooms/{room}/messages`：接收聊天消息并广播。
pub(crate) struct PushMessagesHandler_;

/// 一次 Push 读取的结局。
enum PushOutcome_ {
    /// 请求 suffix 已读尽，携带已发布条数。
    Done {
        /// 已成功发布的条数。
        count_: u64,
    },

    /// 某条消息超过大小上限。
    TooLarge,
}

impl TrEndpointHandler<crate::serving::types::ServerCfg> for PushMessagesHandler_ {
    fn handle<'f, 'x>(
        &'x self,
        ctx_: &'x mut MptpContext<'f, crate::serving::types::ServerCfg>,
    ) -> impl Future<Output = Result<(), ServeError>> + 'x
    where
        'f: 'x,
    {
        async move {
            // 只支持 general 房间；其它房间 404 无体，也不读取请求 suffix。
            if !is_general_room_(ctx_) {
                ctx_.session_mut()
                    .response(Status::NotFound)
                    .no_body_async()
                    .await?;
                return Ok(());
            }
            let hub_ = match ctx_.app_services().get::<ChatHub>() {
                Some(hub_) => hub_.clone(),
                None => {
                    return Err(ServeError::Target {
                        detail: "应用作用域缺少 ChatHub".to_string(),
                    });
                }
            };
            // 读请求 suffix 的作用域独立成块：块结束后 `RequestSuffixRead` 对会话的借用
            // 释放，随后才能写 200 / 413 回复。
            let outcome_ = {
                let view_ = ctx_.req_suffix_async().await?;
                let mut flux_ = TypedJustFlux::<_, ChatPost>::new(view_);
                let mut items_ = flux_.pull_async().await;
                let mut outcome_ = PushOutcome_::Done { count_: 0u64 };
                loop {
                    match items_.next_async().await {
                        Ok(just_) => {
                            let post_ = just_.take();
                            if !post_within_limit_(&post_) {
                                outcome_ = PushOutcome_::TooLarge;
                                break;
                            }
                            match hub_.publish_post_(post_).await {
                                Ok(_message_) => {
                                    if let PushOutcome_::Done { count_ } = &mut outcome_ {
                                        *count_ = count_.wrapping_add(1);
                                    }
                                }
                                Err(err) => {
                                    return Err(ServeError::Target {
                                        detail: err.to_string(),
                                    });
                                }
                            }
                        }
                        // 服务端读到请求 suffix EOF：客户端已半关闭（或数据截断）。
                        Err(StreamError::Decode(_)) => break,
                        Err(err) => {
                            return Err(ServeError::Target {
                                detail: err.to_string(),
                            });
                        }
                    }
                }
                outcome_
            };
            match outcome_ {
                PushOutcome_::Done { count_: _ } => {
                    ctx_.session_mut()
                        .response(Status::Ok)
                        .no_body_async()
                        .await?;
                }
                PushOutcome_::TooLarge => {
                    ctx_.session_mut()
                        .response(K_STATUS_PAYLOAD_TOO_LARGE)
                        .no_body_async()
                        .await?;
                }
            }
            Ok(())
        }
    }
}

/// 当前请求是否指向默认房间 `general`。
fn is_general_room_(ctx_: &MptpContext<'_, crate::serving::types::ServerCfg>) -> bool {
    matches!(ctx_.route().get("room"), Some(room_) if room_ == K_DEFAULT_ROOM)
}

/// 一条 `ChatPost` 的发送者与正文是否都在大小上限内。
fn post_within_limit_(post_: &ChatPost) -> bool {
    post_.sender.len() <= K_MAX_POST_SENDER_BYTES && post_.text.len() <= K_MAX_POST_TEXT_BYTES
}

/// 端点元信息构造辅助：Push `messages` 端点的身份元信息字段。
pub(crate) fn push_endpoint_info_() -> RpcEndpointInfo {
    RpcEndpointInfo {
        namespace: K_ROOM_NAMESPACE,
        service: K_ROOM_SERVICE_PUSH,
        operation: "push_messages",
        pattern: K_ROOM_MESSAGES_PATTERN,
    }
}

#[cfg(test)]
mod tests_ {
    use im_protocol::ChatPost;

    use super::*;

    /// 测试消息大小上限在边界值上判定正确。
    /// Test that the message size limit is enforced exactly at the boundary.
    ///
    /// - 手段：分别构造 sender / text 恰好等于上限与超过上限 1 字节的 `ChatPost`。
    /// - 判断：上限内返回 `true`；任一字段超过上限返回 `false`。
    ///
    /// - Means: build `ChatPost` values whose sender/text equal the limit or exceed it by
    ///   one byte.
    /// - Verdict: within-limit posts return `true`; any oversized field returns `false`.
    #[test]
    fn post_size_limit_boundary_() {
        let at_limit_ = ChatPost {
            sender: "a".repeat(K_MAX_POST_SENDER_BYTES),
            text: "b".repeat(K_MAX_POST_TEXT_BYTES),
        };
        assert!(post_within_limit_(&at_limit_));

        let long_sender_ = ChatPost {
            sender: "a".repeat(K_MAX_POST_SENDER_BYTES + 1usize),
            text: "b".to_string(),
        };
        assert!(!post_within_limit_(&long_sender_));

        let long_text_ = ChatPost {
            sender: "alice".to_string(),
            text: "b".repeat(K_MAX_POST_TEXT_BYTES + 1usize),
        };
        assert!(!post_within_limit_(&long_text_));

        let empty_ = ChatPost {
            sender: String::new(),
            text: String::new(),
        };
        assert!(post_within_limit_(&empty_));
    }
}
