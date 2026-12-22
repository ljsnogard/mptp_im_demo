//! 基于 `#[rpc(service)]` 宏的聊天 Call 服务实现。
//!
//! 协议端 `im_protocol::ChatService` 定义 `CALL /im/v1/chat` 的请求枚举与类型头；本模块用
//! `#[rpc(impl_of(ChatSvc))]` 生成 dispatcher 与 `install_into`，业务逻辑只负责校验房间并
//! 把消息交给房间 actor。消息的广播仍由玩家通过 `Pull` 流完成。
//!
//! # `chat_service`: the macro-generated Call service
//!
//! The protocol crate defines the `CALL /im/v1/chat` contract. This module implements it
//! with `#[rpc(impl_of(ChatSvc))]`; the business method only checks the room and hands the
//! message to the room actor. Fan-out remains the `Pull` stream's job.

use im_protocol::{ChatMessage, ChatPost, ChatService, ChatSvc, K_DEFAULT_ROOM};
use rpc_core_v1::{
    messaging::{RpcError, RpcResult},
    x_deps::{
        abs_cancel::{TrCancellationToken, TrMayCancel},
        abs_mptp::spec::Status,
    },
};
use rpc_svc_macro::rpc;

use crate::room::ChatHub;

/// Call service 的服务端实现：持有房间 actor 的命令句柄。
pub(crate) struct ChatServiceImpl {
    /// 房间 actor 命令句柄；克隆它只是克隆命令发送端。
    hub_: ChatHub,
}

impl ChatServiceImpl {
    /// 用一个 `ChatHub` 构造服务实现。
    pub(crate) fn new_(hub_: ChatHub) -> Self {
        ChatServiceImpl { hub_ }
    }
}

/// `send_message` 的异步实现；取消令牌用于协作式取消。
#[allow(clippy::needless_lifetimes)]
#[::rpc_core_v1::x_deps::gen_mcf2::gen_may_cancel_future(
    SendMessageFuture,
    pub(crate),
    new(pub(crate))
)]
async fn send_message_future_<'f, K>(
    hub_: &'f ChatHub,
    room_: String,
    post_: ChatPost,
    cancel_: K,
) -> RpcResult<ChatMessage>
where
    K: TrCancellationToken,
{
    let _ = cancel_;
    if room_ != K_DEFAULT_ROOM {
        return Err(RpcError::Service {
            status: Status::NotFound,
            message: format!("未知房间：{room_}"),
        });
    }
    hub_.publish_post_(post_)
        .await
        .map_err(|err| RpcError::Transport(err.to_string()))
}

#[rpc(impl_of(ChatSvc))]
impl ChatService for ChatServiceImpl {
    fn send_message(
        &self,
        room: String,
        post: ChatPost,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<ChatMessage>> {
        SendMessageFutureAsync::new(&self.hub_, room, post)
    }
}
