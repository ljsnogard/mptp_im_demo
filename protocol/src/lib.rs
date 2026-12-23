//! MPTP IM 的**协议端 crate**。
//!
//! 这里只放客户端与服务端共同引用的契约：DTO、线上路径与类型头元信息；不依赖
//! `mptp_serving` / `mptp_smux`，也不写传输与服务端状态。
//!
//! 协议形状对应“房间（room）→ 频道（channel）→ 消息”的 Discord 式模型：
//!
//! - `Call im/v1/auth`（[`AuthService`]）负责注册与登录；
//! - `im/v1/account` 与 `im/v1/rooms...` 的 restful 端点由服务端 controller 实现，
//!   客户端用 [`AccountPaths`] / [`RoomPaths`] 拼出运行期 location；
//! - 每个文字频道有自己的 `Pull .../events`（[`ChannelEvent`]）与 `Push .../messages`
//!   （[`ChannelPost`]）端点；语音频道只作为元数据出现。
//!
//! # `im_protocol`
//!
//! Protocol-side contract for the real-product IM demo: DTOs for auth, rooms, channels
//! and channel messages, plus runtime path builders and type-header metadata. It
//! deliberately does not depend on the server framework or transport.

#![no_std]
#![feature(associated_type_defaults)]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};

use abs_cancel::TrMayCancel;
use denco_macro::{Decode, Encode, TrHasTypeId};
use rpc_core_v1::{
    messaging::RpcResult,
    stream::{AcceptType, BodyCodec, RpcDataTypeInfo, TrDataTypeId},
};
use rpc_svc_macro::rpc;

/// 服务端在数据库为空时预置的默认房间名。
///
/// # Examples
///
/// ```
/// assert_eq!(im_protocol::K_DEFAULT_ROOM_NAME, "general");
/// ```
pub const K_DEFAULT_ROOM_NAME: &str = "general";

/// 用户名最大 UTF-8 字节数。
pub const K_MAX_USERNAME_BYTES: usize = 32usize;

/// 密码最小 UTF-8 字节数。
pub const K_MIN_PASSWORD_BYTES: usize = 8usize;

/// 密码最大 UTF-8 字节数。
pub const K_MAX_PASSWORD_BYTES: usize = 128usize;

/// 房间名最大 UTF-8 字节数。
pub const K_MAX_ROOM_NAME_BYTES: usize = 64usize;

/// 频道名最大 UTF-8 字节数。
pub const K_MAX_CHANNEL_NAME_BYTES: usize = 64usize;

/// 单条消息正文最大 UTF-8 字节数。
pub const K_MAX_MESSAGE_BYTES: usize = 4096usize;

/// 认证 Call 服务的完整 location（带前导 `/`）。
pub const K_AUTH_LOCATION: &str = "/im/v1/auth";

/// 当前账号信息的完整 location。
pub const K_ACCOUNT_LOCATION: &str = "/im/v1/account";

/// 注销端点的完整 location。
pub const K_LOGOUT_LOCATION: &str = "/im/v1/account/logout";

/// 房间集合的完整 location。
pub const K_ROOMS_LOCATION: &str = "/im/v1/rooms";

/// 加入房间端点的完整 location。
pub const K_JOIN_ROOM_LOCATION: &str = "/im/v1/rooms/join";

/// 频道消息 `Push` 端点使用的路由模式（无首尾 `/`）。
pub const K_CHANNEL_MESSAGES_PATTERN: &str =
    "im/v1/rooms/{room_id}/channels/{channel_id}/messages";

/// 频道事件 `Pull` 端点使用的路由模式（无首尾 `/`）。
pub const K_CHANNEL_EVENTS_PATTERN: &str = "im/v1/rooms/{room_id}/channels/{channel_id}/events";

/// 校验用户名：长度、首尾空白与允许字符。
///
/// 用户名允许 ASCII 字母、数字与 `_`、`-`、`.`，长度 `1..=K_MAX_USERNAME_BYTES` 字节。
/// 返回 `Ok(())` 表示合法；`Err` 携带稳定的中文原因，便于服务端映射成 400 消息。
///
/// # Examples
///
/// ```
/// assert!(im_protocol::validate_username("alice").is_ok());
/// assert!(im_protocol::validate_username("").is_err());
/// ```
pub fn validate_username(username: &str) -> Result<(), &'static str> {
    if username.is_empty() {
        return Err("用户名不能为空");
    }
    if username.len() > K_MAX_USERNAME_BYTES {
        return Err("用户名过长");
    }
    let valid = username
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'));
    if !valid {
        return Err("用户名只能包含字母、数字、下划线与连字符");
    }
    Ok(())
}

/// 校验密码长度（不检查复杂度；哈希由服务端完成）。
///
/// # Examples
///
/// ```
/// assert!(im_protocol::validate_password("password123").is_ok());
/// assert!(im_protocol::validate_password("short").is_err());
/// ```
pub fn validate_password(password: &str) -> Result<(), &'static str> {
    if password.len() < K_MIN_PASSWORD_BYTES {
        return Err("密码过短");
    }
    if password.len() > K_MAX_PASSWORD_BYTES {
        return Err("密码过长");
    }
    Ok(())
}

/// 校验房间/频道名：非空、首尾无空白、长度受限且不含控制字符。
///
/// # Examples
///
/// ```
/// assert!(im_protocol::validate_space_name("general", im_protocol::K_MAX_ROOM_NAME_BYTES).is_ok());
/// assert!(im_protocol::validate_space_name("   ", im_protocol::K_MAX_ROOM_NAME_BYTES).is_err());
/// ```
pub fn validate_space_name(name: &str, max_bytes: usize) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("名称不能为空");
    }
    if name.len() > max_bytes {
        return Err("名称过长");
    }
    if name.trim() != name {
        return Err("名称首尾不能有空白");
    }
    if name.chars().any(char::is_control) {
        return Err("名称不能包含控制字符");
    }
    Ok(())
}

/// 校验一条消息正文：非空、首尾无控制空白污染且不超过长度上限。
///
/// # Examples
///
/// ```
/// assert!(im_protocol::validate_message_text("hello").is_ok());
/// assert!(im_protocol::validate_message_text("   ").is_err());
/// ```
pub fn validate_message_text(text: &str) -> Result<(), &'static str> {
    if text.trim().is_empty() {
        return Err("消息不能为空");
    }
    if text.len() > K_MAX_MESSAGE_BYTES {
        return Err("消息过长");
    }
    Ok(())
}

/// 频道种类：文字频道与语音频道。
///
/// 语音频道本轮只作为元数据与 UI 展示存在（硬实时对标目标），没有音频端点。
///
/// # Examples
///
/// ```
/// use im_protocol::ChannelKind;
///
/// assert_ne!(ChannelKind::Text, ChannelKind::Voice);
/// ```
#[derive(Clone, Copy, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub enum ChannelKind {
    /// 文字频道：有 Pull 事件流与 Push 发送流。
    Text,

    /// 语音频道：仅元数据占位。
    Voice,
}

/// 一个已注册用户的最小公开信息。
///
/// # Examples
///
/// ```
/// use im_protocol::UserInfo;
///
/// let user = UserInfo { id: 1, username: "alice".into() };
/// assert_eq!(user.username, "alice");
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct UserInfo {
    /// 用户数字标识。
    pub id: u64,

    /// 用户名（唯一）。
    pub username: String,
}

/// 登录/注册成功后的会话信息。
///
/// `token` 由客户端保存并通过 `Authorization` 请求头原样携带（不带 `Bearer` 前缀）。
///
/// # Examples
///
/// ```
/// use im_protocol::{SessionInfo, UserInfo};
///
/// let session = SessionInfo {
///     token: "opaque".into(),
///     user: UserInfo { id: 1, username: "alice".into() },
/// };
/// assert_eq!(session.user.id, 1);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct SessionInfo {
    /// 不透明会话 token（只能通过安全信道传输）。
    pub token: String,

    /// 该会话对应的用户。
    pub user: UserInfo,
}

/// 一个频道的描述。
///
/// # Examples
///
/// ```
/// use im_protocol::{ChannelInfo, ChannelKind};
///
/// let channel = ChannelInfo {
///     id: 2,
///     room_id: 1,
///     name: "general".into(),
///     kind: ChannelKind::Text,
/// };
/// assert_eq!(channel.kind, ChannelKind::Text);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct ChannelInfo {
    /// 频道标识。
    pub id: u64,

    /// 所属房间标识。
    pub room_id: u64,

    /// 频道名（同一房间内唯一）。
    pub name: String,

    /// 频道种类。
    pub kind: ChannelKind,
}

/// 一个聊天室（房间）的描述，包含其频道列表。
///
/// `joined` 表示当前请求用户是否已加入该房间。
///
/// # Examples
///
/// ```
/// use im_protocol::RoomInfo;
///
/// let room = RoomInfo {
///     id: 1,
///     name: "general".into(),
///     owner_id: 1,
///     joined: true,
///     channels: Vec::new(),
/// };
/// assert!(room.joined);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct RoomInfo {
    /// 房间标识。
    pub id: u64,

    /// 房间名（全局唯一）。
    pub name: String,

    /// 创建者的用户标识。
    pub owner_id: u64,

    /// 当前用户是否已加入该房间。
    pub joined: bool,

    /// 房间内的频道，按创建顺序排列。
    pub channels: Vec<ChannelInfo>,
}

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
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct RoomList {
    /// 当前可见的全部房间。
    pub rooms: Vec<RoomInfo>,
}

/// 频道列表响应。
///
/// # Examples
///
/// ```
/// use im_protocol::ChannelList;
///
/// let list = ChannelList { channels: Vec::new() };
/// assert!(list.channels.is_empty());
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct ChannelList {
    /// 指定房间内的频道。
    pub channels: Vec<ChannelInfo>,
}

/// 创建房间的请求体。
///
/// # Examples
///
/// ```
/// use im_protocol::CreateRoom;
///
/// let request = CreateRoom { name: "rust".into() };
/// assert_eq!(request.name, "rust");
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct CreateRoom {
    /// 新房间名。
    pub name: String,
}

/// 加入房间的请求体。
///
/// # Examples
///
/// ```
/// use im_protocol::JoinRoom;
///
/// let request = JoinRoom { room_id: 7 };
/// assert_eq!(request.room_id, 7);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct JoinRoom {
    /// 要加入的房间标识。
    pub room_id: u64,
}

/// 创建频道的请求体。
///
/// # Examples
///
/// ```
/// use im_protocol::{ChannelKind, CreateChannel};
///
/// let request = CreateChannel { name: "random".into(), kind: ChannelKind::Text };
/// assert_eq!(request.kind, ChannelKind::Text);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct CreateChannel {
    /// 新频道名。
    pub name: String,

    /// 新频道种类。
    pub kind: ChannelKind,
}

/// 无业务数据的成功确认。
///
/// # Examples
///
/// ```
/// use im_protocol::Ack;
///
/// assert_eq!(Ack { ok: true }, Ack { ok: true });
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct Ack {
    /// 操作是否成功。
    pub ok: bool,
}

/// 客户端通过某文字频道的 `Push` 流发送的一条消息。
///
/// 发送者身份取自认证上下文，不在请求里由客户端声明。
///
/// # Examples
///
/// ```
/// use im_protocol::ChannelPost;
///
/// let post = ChannelPost { text: "hello".into() };
/// assert_eq!(post.text, "hello");
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct ChannelPost {
    /// 消息正文。
    pub text: String,
}

/// 服务端广播到某文字频道的一条聊天消息。
///
/// # Examples
///
/// ```
/// use im_protocol::ChatMessage;
///
/// let message = ChatMessage {
///     seq: 1,
///     room_id: 1,
///     channel_id: 2,
///     sender_id: 3,
///     sender: "alice".into(),
///     text: "hello".into(),
///     timestamp_ms: 1_700_000_000_000,
/// };
/// assert_eq!(message.seq, 1);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub struct ChatMessage {
    /// 频道内由服务端分配的单调序号。
    pub seq: u64,

    /// 所属房间标识。
    pub room_id: u64,

    /// 所属频道标识。
    pub channel_id: u64,

    /// 发送者用户标识。
    pub sender_id: u64,

    /// 发送者用户名。
    pub sender: String,

    /// 消息正文。
    pub text: String,

    /// 服务端接收消息时的 Unix 毫秒时间戳。
    pub timestamp_ms: u64,
}

/// 一个文字频道 `Pull` 流里逐项发送的事件。
///
/// `Ping` 由频道 actor 在空闲时周期性写入 PEBB，用于让断开的订阅者在后续写入时被
/// 发现；UI 不显示它。
///
/// # Examples
///
/// ```
/// use im_protocol::ChannelEvent;
///
/// let event = ChannelEvent::Ping;
/// assert_eq!(event, ChannelEvent::Ping);
/// ```
#[derive(Clone, Debug, Decode, Encode, PartialEq, Eq, TrHasTypeId)]
pub enum ChannelEvent {
    /// 一条频道聊天消息。
    Message(ChatMessage),

    /// 空闲心跳事件。
    Ping,
}

/// 生成 `im/v1/rooms/{room_id}` 的 location。
///
/// # Examples
///
/// ```
/// assert_eq!(im_protocol::room_location(7), "/im/v1/rooms/7");
/// ```
pub fn room_location(room_id: u64) -> String {
    format!("/im/v1/rooms/{room_id}")
}

/// 生成某个房间的频道集合 location。
///
/// # Examples
///
/// ```
/// assert_eq!(im_protocol::room_channels_location(7), "/im/v1/rooms/7/channels");
/// ```
pub fn room_channels_location(room_id: u64) -> String {
    format!("/im/v1/rooms/{room_id}/channels")
}

/// 生成离开房间（`Drop .../members/me`）的 location。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::room_leave_location(7),
///     "/im/v1/rooms/7/members/me"
/// );
/// ```
pub fn room_leave_location(room_id: u64) -> String {
    format!("/im/v1/rooms/{room_id}/members/me")
}

/// 生成某文字频道事件 `Pull` 流的完整 location。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::channel_events_location(7, 9),
///     "/im/v1/rooms/7/channels/9/events"
/// );
/// ```
pub fn channel_events_location(room_id: u64, channel_id: u64) -> String {
    format!("/im/v1/rooms/{room_id}/channels/{channel_id}/events")
}

/// 生成某文字频道消息 `Push` 流的完整 location。
///
/// # Examples
///
/// ```
/// assert_eq!(
///     im_protocol::channel_messages_location(7, 9),
///     "/im/v1/rooms/7/channels/9/messages"
/// );
/// ```
pub fn channel_messages_location(room_id: u64, channel_id: u64) -> String {
    format!("/im/v1/rooms/{room_id}/channels/{channel_id}/messages")
}

/// 聊天室认证服务契约：注册与登录。
///
/// 两个方法都是公开端点（无需 `Authorization`）；成功时返回 [`SessionInfo`]，其中
/// `token` 用于后续所有受保护请求。
///
/// # Examples
///
/// ```no_run
/// use im_protocol::AuthService;
/// fn _assert_trait_is_object_usable<T: AuthService>() {}
/// ```
#[rpc(service = "im/v1/auth", api = AuthSvc)]
pub trait AuthService {
    /// 注册新用户并自动登录。
    ///
    /// 用户名无法满足校验、已被占用时返回业务错误；密码由服务端以 Argon2id 哈希后
    /// 存储。
    fn register(
        &self,
        username: String,
        password: String,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<SessionInfo>>;

    /// 用用户名与密码登录。
    ///
    /// 用户名不存在与密码错误返回同一类业务错误，避免泄露账号是否存在。
    fn login(
        &self,
        username: String,
        password: String,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<SessionInfo>>;
}

/// 文字频道事件 `Pull` 端点的类型头元信息。
///
/// 响应 suffix 的 item 类型是 [`ChannelEvent`]；`Accept` 声明客户端期望同一类型。
///
/// # Examples
///
/// ```
/// use im_protocol::channel_events_info;
///
/// let info = channel_events_info();
/// assert!(info.response_suffix().is_some());
/// assert!(info.accept().is_some());
/// ```
pub fn channel_events_info() -> RpcDataTypeInfo {
    RpcDataTypeInfo::new(BodyCodec::MsgPack)
        .with_response_suffix(ChannelEvent::DATA_TYPE_ID)
        .with_accept(AcceptType::new(
            BodyCodec::MsgPack,
            Some(ChannelEvent::DATA_TYPE_ID),
        ))
}

/// 文字频道消息 `Push` 端点的类型头元信息。
///
/// 请求 suffix 的 item 类型是 [`ChannelPost`]；Push 的响应不带类型数据的 body。
///
/// # Examples
///
/// ```
/// use im_protocol::channel_messages_info;
///
/// let info = channel_messages_info();
/// assert!(info.request_suffix().is_some());
/// assert!(info.accept().is_none());
/// ```
pub fn channel_messages_info() -> RpcDataTypeInfo {
    RpcDataTypeInfo::new(BodyCodec::MsgPack).with_request_suffix(ChannelPost::DATA_TYPE_ID)
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试路径构造函数与常量模式一致。
    /// Test that the path builders agree with the route patterns.
    ///
    /// - 手段：对给定 room/channel 调用三个 location 构造函数，与字面量比对。
    /// - 判断：返回值与协议约定的完整路径完全一致。
    ///
    /// - Means: call the location builders for fixed ids and compare with literals.
    /// - Verdict: results match the agreed full paths.
    #[test]
    fn location_builders_() {
        assert_eq!(room_location(7u64), "/im/v1/rooms/7");
        assert_eq!(room_channels_location(7u64), "/im/v1/rooms/7/channels");
        assert_eq!(room_leave_location(7u64), "/im/v1/rooms/7/members/me");
        assert_eq!(
            channel_events_location(7u64, 9u64),
            "/im/v1/rooms/7/channels/9/events"
        );
        assert_eq!(
            channel_messages_location(7u64, 9u64),
            "/im/v1/rooms/7/channels/9/messages"
        );
    }

    /// 测试用户名、密码、空间名与消息文本的输入校验。
    /// Test validation of usernames, passwords, space names and message text.
    ///
    /// - 手段：分别喂入合法与越界/非法输入调用各校验函数。
    /// - 判断：合法输入返回 `Ok`，非法输入返回对应错误。
    ///
    /// - Means: feed valid and invalid inputs to each validation helper.
    /// - Verdict: valid inputs return `Ok`, invalid inputs return errors.
    #[test]
    fn input_validation_() {
        assert!(validate_username("alice_1").is_ok());
        assert!(validate_username("").is_err());
        assert!(validate_username("has space").is_err());
        assert!(validate_username(&"a".repeat(K_MAX_USERNAME_BYTES + 1usize)).is_err());

        assert!(validate_password("password123").is_ok());
        assert!(validate_password("short").is_err());
        assert!(validate_password(&"p".repeat(K_MAX_PASSWORD_BYTES + 1usize)).is_err());

        assert!(validate_space_name("general", K_MAX_ROOM_NAME_BYTES).is_ok());
        assert!(validate_space_name(" general", K_MAX_ROOM_NAME_BYTES).is_err());
        assert!(validate_space_name("", K_MAX_ROOM_NAME_BYTES).is_err());

        assert!(validate_message_text("hello").is_ok());
        assert!(validate_message_text("   ").is_err());
        assert!(validate_message_text(&"x".repeat(K_MAX_MESSAGE_BYTES + 1usize)).is_err());
    }

    /// 测试频道 Pull / Push 类型头分别声明了正确的方向。
    /// Test that channel Pull/Push type headers declare the right directions.
    ///
    /// - 手段：构造 Pull / Push 元信息并读取 suffix 与 accept 字段。
    /// - 判断：Pull 有响应 suffix 与 accept；Push 有请求 suffix 且没有 accept。
    ///
    /// - Means: build pull/push info and inspect suffix and accept accessors.
    /// - Verdict: Pull has a response suffix and accept; Push has a request suffix and no
    ///   accept.
    #[test]
    fn type_info_directions_() {
        let pull = channel_events_info();
        assert_eq!(pull.response_suffix(), Some(ChannelEvent::DATA_TYPE_ID));
        assert_eq!(pull.request_suffix(), None);
        assert!(pull.accept().is_some());

        let push = channel_messages_info();
        assert_eq!(push.request_suffix(), Some(ChannelPost::DATA_TYPE_ID));
        assert_eq!(push.response_suffix(), None);
        assert!(push.accept().is_none());
    }
}
