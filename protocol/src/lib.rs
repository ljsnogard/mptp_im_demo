//! MPTP IM demo 的**协议端 crate**。
//!
//! 这里只放客户端与服务端共同引用的契约：DTO、线上路径常量与类型头元信息；
//! 不依赖 `mptp_serving` / `mptp_smux`，也不写传输与服务端状态。
//!
//! # `im_protocol`
//!
//! Protocol-side contract for the MPTP IM demo: DTOs, wire path constants and type-header
//! metadata. It deliberately does not depend on the server framework or transport.

#![no_std]
#![feature(associated_type_defaults)]

extern crate alloc;

use alloc::{string::String, vec::Vec};

use abs_cancel::TrMayCancel;
use denco_macro::{Decode, Encode, TrHasTypeId};
use rpc_core_v1::{
    impl_body_codec,
    messaging::RpcResult,
    stream::{AcceptType, BodyCodec, RpcDataTypeInfo, TrDataTypeId},
};
use rpc_svc_macro::rpc;

/// 默认群聊房间名。
///
/// # Examples
///
/// ```
/// assert_eq!(im_protocol::K_DEFAULT_ROOM, "general");
/// ```
pub const K_DEFAULT_ROOM: &str = "general";

/// 服务端默认房间 `Pull` 端点使用的路由模式（无首尾 `/`）。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::K_ROOM_EVENTS_PATTERN,
///     "im/v1/rooms/general/events"
/// );
/// ```
pub const K_ROOM_EVENTS_PATTERN: &str = "im/v1/rooms/general/events";

/// 服务端 `Push` 端点使用的路由模式（无首尾 `/`）。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::K_ROOM_MESSAGES_PATTERN,
///     "im/v1/rooms/{room}/messages"
/// );
/// ```
pub const K_ROOM_MESSAGES_PATTERN: &str = "im/v1/rooms/{room}/messages";

/// 客户端打开默认房间 `Pull` 流使用的完整路径（带前导 `/`）。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::K_ROOM_EVENTS_LOCATION,
///     "/im/v1/rooms/general/events"
/// );
/// ```
pub const K_ROOM_EVENTS_LOCATION: &str = "/im/v1/rooms/general/events";

/// 客户端打开默认房间 `Push` 流使用的完整路径（带前导 `/`）。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::K_ROOM_MESSAGES_LOCATION,
///     "/im/v1/rooms/general/messages"
/// );
/// ```
pub const K_ROOM_MESSAGES_LOCATION: &str = "/im/v1/rooms/general/messages";

/// 客户端通过 `Push` 发送的一条聊天消息。
///
/// 发送者与文本由客户端提供；服务端在广播前补齐序号与时间。
///
/// # Examples
///
/// ```
/// use im_protocol::ChatPost;
///
/// let post = ChatPost {
///     sender: "alice".into(),
///     text: "hello".into(),
/// };
/// assert_eq!(post.sender, "alice");
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, TrHasTypeId)]
pub struct ChatPost {
    /// 发送者昵称（本 demo 不启用认证，由客户端声明）。
    pub sender: String,

    /// 消息正文。
    pub text: String,
}

impl_body_codec!(ChatPost);

/// 服务端广播给订阅者的一条聊天消息。
///
/// # Examples
///
/// ```
/// use im_protocol::ChatMessage;
///
/// let message = ChatMessage {
///     seq: 1,
///     sender: "alice".into(),
///     text: "hello".into(),
///     timestamp_ms: 1_700_000_000_000,
/// };
/// assert_eq!(message.seq, 1);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, TrHasTypeId)]
pub struct ChatMessage {
    /// 房间内由服务端分配的单调序号。
    pub seq: u64,

    /// 发送者昵称。
    pub sender: String,

    /// 消息正文。
    pub text: String,

    /// 服务端接收消息时的 Unix 毫秒时间戳。
    pub timestamp_ms: u64,
}

impl_body_codec!(ChatMessage);

/// `Pull` 流里逐项发送的事件。
///
/// `Ping` 由服务端在空闲时周期性写入 PEBB，用于让断开的客户端在下一次写入时被发现；
/// UI 不显示它。
///
/// # Examples
///
/// ```
/// use im_protocol::{ChatMessage, RoomEvent};
///
/// let event = RoomEvent::Ping;
/// assert_eq!(event, RoomEvent::Ping);
/// let message = RoomEvent::Message(ChatMessage {
///     seq: 1,
///     sender: "alice".into(),
///     text: "hello".into(),
///     timestamp_ms: 0,
/// });
/// assert!(matches!(message, RoomEvent::Message(_)));
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, TrHasTypeId)]
pub enum RoomEvent {
    /// 一条聊天消息。
    Message(ChatMessage),

    /// 空闲心跳事件。
    Ping,
}

impl_body_codec!(RoomEvent);

/// 一个房间的摘要信息。
///
/// # Examples
///
/// ```
/// use im_protocol::RoomInfo;
///
/// let room = RoomInfo {
///     id: 1,
///     name: "general".into(),
///     message_count: 0,
/// };
/// assert_eq!(room.id, 1);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, TrHasTypeId)]
pub struct RoomInfo {
    /// 房间标识。
    pub id: u64,

    /// 房间名。
    pub name: String,

    /// 房间内已经广播的消息条数（当前 demo 只维护默认房间，未持久化）。
    pub message_count: u64,
}

impl_body_codec!(RoomInfo);

/// 房间列表响应。
///
/// # Examples
///
/// ```
/// use im_protocol::RoomList;
///
/// let list = RoomList { rooms: Vec::new() };
/// assert!(list.rooms.is_empty());
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, TrHasTypeId)]
pub struct RoomList {
    /// 当前可见的房间。
    pub rooms: Vec<RoomInfo>,
}

impl_body_codec!(RoomList);

/// 创建房间的请求体。
///
/// # Examples
///
/// ```
/// use im_protocol::CreateRoom;
///
/// let request = CreateRoom { name: "random".into() };
/// assert_eq!(request.name, "random");
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, TrHasTypeId)]
pub struct CreateRoom {
    /// 期望的房间名。
    pub name: String,
}

impl_body_codec!(CreateRoom);

/// 聊天室服务契约：向默认房间发送一条消息并返回服务端补齐序号/时间后的完整消息。
///
/// 客户端通过 `#[rpc]` 宏生成的 `ClientProxy` 调用；服务端通过 `#[rpc(impl_of(ChatSvc))]`
/// 实现。房间广播仍由 `Pull im/v1/rooms/{room}/events` 流完成。
///
/// # Examples
///
/// ```no_run
/// use im_protocol::{ChatPost, ChatService};
/// // 调用方通常在本 crate 之外通过宏生成的 ClientProxy 使用 `ChatService`。
/// fn _assert_trait_is_object_usable<T: ChatService>() {}
/// ```
#[rpc(service = "im/v1/chat", api = ChatSvc)]
pub trait ChatService {
    /// 向房间发送一条消息。
    ///
    /// `room` 当前只支持默认房间 [`K_DEFAULT_ROOM`]；`post` 是发送者与文本。
    fn send_message(
        &self,
        room: String,
        post: ChatPost,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<ChatMessage>>;
}

/// 默认房间 `Pull` 端点的类型头元信息。
///
/// 响应 suffix 的 item 类型是 [`RoomEvent`]；`Accept` 声明客户端期望同一类型。
///
/// # Examples
///
/// ```
/// use im_protocol::chat_pull_info;
///
/// let info = chat_pull_info();
/// assert!(info.response_suffix().is_some());
/// assert!(info.accept().is_some());
/// ```
pub fn chat_pull_info() -> RpcDataTypeInfo {
    RpcDataTypeInfo::new(BodyCodec::MsgPack)
        .with_response_suffix(RoomEvent::DATA_TYPE_ID)
        .with_accept(AcceptType::new(
            BodyCodec::MsgPack,
            Some(RoomEvent::DATA_TYPE_ID),
        ))
}

/// 默认房间 `Push` 端点的类型头元信息。
///
/// 请求 suffix 的 item 类型是 [`ChatPost`]；Push 的响应不带类型数据的 body。
///
/// # Examples
///
/// ```
/// use im_protocol::chat_push_info;
///
/// let info = chat_push_info();
/// assert!(info.request_suffix().is_some());
/// assert!(info.accept().is_none());
/// ```
pub fn chat_push_info() -> RpcDataTypeInfo {
    RpcDataTypeInfo::new(BodyCodec::MsgPack).with_request_suffix(ChatPost::DATA_TYPE_ID)
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试默认房间的 Pull / Push 类型头分别声明了正确的方向。
    /// Test that default-room Pull/Push type headers declare the right directions.
    ///
    /// - 手段：分别构造 pull / push 元信息并读取 `response_suffix`、`request_suffix`、`accept`。
    /// - 判断：Pull 有响应 suffix 与 accept；Push 有请求 suffix 且不声明 accept。
    ///
    /// - Means: build pull/push info and inspect `response_suffix`, `request_suffix` and
    ///   `accept`.
    /// - Verdict: Pull has a response suffix and accept; Push has a request suffix and no
    ///   accept.
    #[test]
    fn type_info_directions_() {
        let pull = chat_pull_info();
        assert_eq!(pull.response_suffix(), Some(RoomEvent::DATA_TYPE_ID));
        assert_eq!(pull.request_suffix(), None);
        assert!(pull.accept().is_some());

        let push = chat_push_info();
        assert_eq!(push.request_suffix(), Some(ChatPost::DATA_TYPE_ID));
        assert_eq!(push.response_suffix(), None);
        assert!(push.accept().is_none());
    }
}
