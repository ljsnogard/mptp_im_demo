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
//! # allocator 参数 `B`
//!
//! 所有 DTO 带一个 allocator 类型参数 `B`，字段直接写 `abs_str::String<B>` /
//! `Vec<T, B>` 等 allocator-aware 类型。结构体声明处的约束是 denco 识别 allocator 参数
//! 所需的最小集合 `B: Allocator`（嵌套 DTO 的内部子机只传播这一约束）；协议 trait、
//! 类型头辅助与 `rpc_svc_macro` 生成的调用点使用 `B: TrBumpListAlloc + AllocatorClone`，
//! 因此调用方按 `RoomInfo<B>` 实例化时可直接以 `BumpListAlloc` 作为 `B`。allocator
//! 不参与 wire 与 `TrHasTypeId` 指纹。
//!
//! # `im_protocol`
//!
//! Protocol-side contract for the real-product IM demo: DTOs for auth, rooms, channels
//! and channel messages, plus runtime path builders and type-header metadata. It
//! deliberately does not depend on the server framework or transport.

#![no_std]
#![feature(allocator_ext)]
#![feature(associated_type_defaults)]

extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use core::alloc::AllocatorClone;

use abs_cancel::TrMayCancel;
use bumplist_alloc::TrBumpListAlloc;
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
pub const K_CHANNEL_MESSAGES_PATTERN: &str = "im/v1/rooms/{room_id}/channels/{channel_id}/messages";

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
/// `B` 是承载字符串分配的 arena；wire 与类型指纹不随 `B` 改变。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::UserInfo;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let user = UserInfo {
///         id: 1,
///         username: abs_str::String::from_str_in("alice", bump),
///     };
///     assert_eq!(user.username.as_str(), "alice");
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct UserInfo<B: core::alloc::Allocator> {
    /// 用户数字标识。
    pub id: u64,

    /// 用户名（唯一）。
    pub username: abs_str::String<B>,
}

/// 登录/注册成功后的会话信息。
///
/// `token` 由客户端保存并通过 `Authorization` 请求头原样携带（不带 `Bearer` 前缀）。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::{SessionInfo, UserInfo};
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let session = SessionInfo {
///         token: abs_str::String::from_str_in("opaque", bump.clone()),
///         user: UserInfo {
///             id: 1,
///             username: abs_str::String::from_str_in("alice", bump),
///         },
///     };
///     assert_eq!(session.user.id, 1);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct SessionInfo<B: core::alloc::Allocator> {
    /// 不透明会话 token（只能通过安全信道传输）。
    pub token: abs_str::String<B>,

    /// 该会话对应的用户。
    pub user: UserInfo<B>,
}

/// 一个频道的描述。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::{ChannelInfo, ChannelKind};
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let channel = ChannelInfo {
///         id: 2,
///         room_id: 1,
///         name: abs_str::String::from_str_in("general", bump),
///         kind: ChannelKind::Text,
///     };
///     assert_eq!(channel.kind, ChannelKind::Text);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct ChannelInfo<B: core::alloc::Allocator> {
    /// 频道标识。
    pub id: u64,

    /// 所属房间标识。
    pub room_id: u64,

    /// 频道名（同一房间内唯一）。
    pub name: abs_str::String<B>,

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
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::RoomInfo;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let room = RoomInfo {
///         id: 1,
///         name: abs_str::String::from_str_in("general", bump.clone()),
///         owner_id: 1,
///         joined: true,
///         channels: alloc::vec::Vec::new_in(bump),
///     };
///     assert!(room.joined);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct RoomInfo<B: core::alloc::Allocator> {
    /// 房间标识。
    pub id: u64,

    /// 房间名（全局唯一）。
    pub name: abs_str::String<B>,

    /// 创建者的用户标识。
    pub owner_id: u64,

    /// 当前用户是否已加入该房间。
    pub joined: bool,

    /// 房间内的频道，按创建顺序排列。
    pub channels: Vec<ChannelInfo<B>, B>,
}

/// 房间列表响应。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::RoomList;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let list = RoomList {
///         rooms: alloc::vec::Vec::new_in(bump),
///     };
///     assert!(list.rooms.is_empty());
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct RoomList<B: core::alloc::Allocator> {
    /// 当前可见的全部房间。
    pub rooms: Vec<RoomInfo<B>, B>,
}

/// 频道列表响应。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::ChannelList;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let list = ChannelList {
///         channels: alloc::vec::Vec::new_in(bump),
///     };
///     assert!(list.channels.is_empty());
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct ChannelList<B: core::alloc::Allocator> {
    /// 指定房间内的频道。
    pub channels: Vec<ChannelInfo<B>, B>,
}

/// 创建房间的请求体。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::CreateRoom;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let request = CreateRoom {
///         name: abs_str::String::from_str_in("rust", bump),
///     };
///     assert_eq!(request.name.as_str(), "rust");
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct CreateRoom<B: core::alloc::Allocator> {
    /// 新房间名。
    pub name: abs_str::String<B>,
}

/// 加入房间的请求体。
///
/// `_alloc` 只用于占住 allocator 类型参数，不参与 wire；协议 DTO 统一以 `B` 参数化，
/// 即使字段本身不含需要分配的内存。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use core::marker::PhantomData;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::JoinRoom;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>() {
///     let request: JoinRoom<B> = JoinRoom {
///         room_id: 7,
///         _alloc: PhantomData,
///     };
///     assert_eq!(request.room_id, 7);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct JoinRoom<B: core::alloc::Allocator> {
    /// 要加入的房间标识。
    pub room_id: u64,

    /// allocator 类型占位，不参与 wire。
    #[doc(hidden)]
    pub _alloc: core::marker::PhantomData<B>,
}

/// 创建频道的请求体。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::{ChannelKind, CreateChannel};
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let request = CreateChannel {
///         name: abs_str::String::from_str_in("random", bump),
///         kind: ChannelKind::Text,
///     };
///     assert_eq!(request.kind, ChannelKind::Text);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct CreateChannel<B: core::alloc::Allocator> {
    /// 新频道名。
    pub name: abs_str::String<B>,

    /// 新频道种类。
    pub kind: ChannelKind,
}

/// 无业务数据的成功确认。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use core::marker::PhantomData;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::Ack;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>() {
///     let ack: Ack<B> = Ack {
///         ok: true,
///         _alloc: PhantomData,
///     };
///     assert!(ack.ok);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct Ack<B: core::alloc::Allocator> {
    /// 操作是否成功。
    pub ok: bool,

    /// allocator 类型占位，不参与 wire。
    #[doc(hidden)]
    pub _alloc: core::marker::PhantomData<B>,
}

/// 客户端通过某文字频道的 `Push` 流发送的一条消息。
///
/// 发送者身份取自认证上下文，不在请求里由客户端声明。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::ChannelPost;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let post = ChannelPost {
///         text: abs_str::String::from_str_in("hello", bump),
///     };
///     assert_eq!(post.text.as_str(), "hello");
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct ChannelPost<B: core::alloc::Allocator> {
    /// 消息正文。
    pub text: abs_str::String<B>,
}

/// 服务端广播到某文字频道的一条聊天消息。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::ChatMessage;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>(bump: B) {
///     let message = ChatMessage {
///         seq: 1,
///         room_id: 1,
///         channel_id: 2,
///         sender_id: 3,
///         sender: abs_str::String::from_str_in("alice", bump.clone()),
///         text: abs_str::String::from_str_in("hello", bump),
///         timestamp_ms: 1_700_000_000_000,
///     };
///     assert_eq!(message.seq, 1);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub struct ChatMessage<B: core::alloc::Allocator> {
    /// 频道内由服务端分配的单调序号。
    pub seq: u64,

    /// 所属房间标识。
    pub room_id: u64,

    /// 所属频道标识。
    pub channel_id: u64,

    /// 发送者用户标识。
    pub sender_id: u64,

    /// 发送者用户名。
    pub sender: abs_str::String<B>,

    /// 消息正文。
    pub text: abs_str::String<B>,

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
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::ChannelEvent;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>() {
///     let event: ChannelEvent<B> = ChannelEvent::Ping;
///     assert_eq!(event, ChannelEvent::Ping);
/// }
/// ```
#[derive(Clone, Decode, Encode, TrHasTypeId)]
pub enum ChannelEvent<B: core::alloc::Allocator> {
    /// 一条频道聊天消息。
    Message(ChatMessage<B>),

    /// 空闲心跳事件。
    Ping,
}

// 手写 Debug / PartialEq / Eq：`BumpListAlloc` 不实现 Debug / PartialEq，而字段里的
// `abs_str::String<B>` / `Vec<T, B>` 在 `B: Allocator` 下已经能比较与打印；derive 会把
// 不必要的 `B: Debug` / `B: PartialEq` 约束加到 DTO 上，导致 `DefaultBump` 无法使用。

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for UserInfo<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("UserInfo")
            .field("id", &self.id)
            .field("username", &self.username)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for UserInfo<B> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.username == other.username
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for UserInfo<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for SessionInfo<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SessionInfo")
            .field("token", &self.token)
            .field("user", &self.user)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for SessionInfo<B> {
    fn eq(&self, other: &Self) -> bool {
        self.token == other.token && self.user == other.user
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for SessionInfo<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for ChannelInfo<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChannelInfo")
            .field("id", &self.id)
            .field("room_id", &self.room_id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for ChannelInfo<B> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.room_id == other.room_id
            && self.name == other.name
            && self.kind == other.kind
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for ChannelInfo<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for RoomInfo<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RoomInfo")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("owner_id", &self.owner_id)
            .field("joined", &self.joined)
            .field("channels", &self.channels)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for RoomInfo<B> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.owner_id == other.owner_id
            && self.joined == other.joined
            && self.channels == other.channels
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for RoomInfo<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for RoomList<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RoomList")
            .field("rooms", &self.rooms)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for RoomList<B> {
    fn eq(&self, other: &Self) -> bool {
        self.rooms == other.rooms
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for RoomList<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for ChannelList<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChannelList")
            .field("channels", &self.channels)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for ChannelList<B> {
    fn eq(&self, other: &Self) -> bool {
        self.channels == other.channels
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for ChannelList<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for CreateRoom<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CreateRoom")
            .field("name", &self.name)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for CreateRoom<B> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for CreateRoom<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for JoinRoom<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("JoinRoom")
            .field("room_id", &self.room_id)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for JoinRoom<B> {
    fn eq(&self, other: &Self) -> bool {
        self.room_id == other.room_id
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for JoinRoom<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for CreateChannel<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CreateChannel")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for CreateChannel<B> {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.kind == other.kind
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for CreateChannel<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for Ack<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Ack").field("ok", &self.ok).finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for Ack<B> {
    fn eq(&self, other: &Self) -> bool {
        self.ok == other.ok
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for Ack<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for ChannelPost<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChannelPost")
            .field("text", &self.text)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for ChannelPost<B> {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for ChannelPost<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for ChatMessage<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ChatMessage")
            .field("seq", &self.seq)
            .field("room_id", &self.room_id)
            .field("channel_id", &self.channel_id)
            .field("sender_id", &self.sender_id)
            .field("sender", &self.sender)
            .field("text", &self.text)
            .field("timestamp_ms", &self.timestamp_ms)
            .finish()
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for ChatMessage<B> {
    fn eq(&self, other: &Self) -> bool {
        self.seq == other.seq
            && self.room_id == other.room_id
            && self.channel_id == other.channel_id
            && self.sender_id == other.sender_id
            && self.sender == other.sender
            && self.text == other.text
            && self.timestamp_ms == other.timestamp_ms
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for ChatMessage<B> {}

impl<B: TrBumpListAlloc + AllocatorClone> core::fmt::Debug for ChannelEvent<B> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ChannelEvent::Message(message) => f
                .debug_tuple("ChannelEvent::Message")
                .field(message)
                .finish(),
            ChannelEvent::Ping => f.write_str("ChannelEvent::Ping"),
        }
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> PartialEq for ChannelEvent<B> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ChannelEvent::Message(left), ChannelEvent::Message(right)) => left == right,
            (ChannelEvent::Ping, ChannelEvent::Ping) => true,
            _ => false,
        }
    }
}

impl<B: TrBumpListAlloc + AllocatorClone> Eq for ChannelEvent<B> {}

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
/// `token` 用于后续所有受保护请求。`B` 是两端各自选择的 arena：客户端使用
/// `PluggableMptpClient` 的 bump，服务端使用 `MptpContext` 的 bump。
///
/// # Examples
///
/// ```no_run
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::AuthService;
///
/// fn _assert_trait_is_object_usable<B: TrBumpListAlloc + AllocatorClone, T: AuthService<B>>() {}
/// ```
#[rpc(service = "im/v1/auth", api = AuthSvc)]
pub trait AuthService<B: TrBumpListAlloc + AllocatorClone> {
    /// 注册新用户并自动登录。
    ///
    /// 用户名无法满足校验、已被占用时返回业务错误；密码由服务端以 Argon2id 哈希后
    /// 存储。
    fn register(
        &self,
        username: String,
        password: String,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<SessionInfo<B>>>;

    /// 用用户名与密码登录。
    ///
    /// 用户名不存在与密码错误返回同一类业务错误，避免泄露账号是否存在。
    fn login(
        &self,
        username: String,
        password: String,
    ) -> impl TrMayCancel<'_, MayCancelOutput = RpcResult<SessionInfo<B>>>;
}

/// 文字频道事件 `Pull` 端点的类型头元信息。
///
/// 响应 suffix 的 item 类型是 [`ChannelEvent`]；`Accept` 声明客户端期望同一类型。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::channel_events_info;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>() {
///     let info = channel_events_info::<B>();
///     assert!(info.response_suffix().is_some());
///     assert!(info.accept().is_some());
/// }
/// ```
pub fn channel_events_info<B: TrBumpListAlloc + AllocatorClone>() -> RpcDataTypeInfo {
    RpcDataTypeInfo::new(BodyCodec::MsgPack)
        .with_response_suffix(<ChannelEvent<B> as TrDataTypeId>::DATA_TYPE_ID)
        .with_accept(AcceptType::new(
            BodyCodec::MsgPack,
            Some(<ChannelEvent<B> as TrDataTypeId>::DATA_TYPE_ID),
        ))
}

/// 文字频道消息 `Push` 端点的类型头元信息。
///
/// 请求 suffix 的 item 类型是 [`ChannelPost`]；Push 的响应不带类型数据的 body。
///
/// # Examples
///
/// ```
/// #![feature(allocator_ext)]
/// extern crate alloc;
///
/// use core::alloc::AllocatorClone;
/// use bumplist_alloc::TrBumpListAlloc;
/// use im_protocol::channel_messages_info;
///
/// fn demo<B: TrBumpListAlloc + AllocatorClone>() {
///     let info = channel_messages_info::<B>();
///     assert!(info.request_suffix().is_some());
///     assert!(info.accept().is_none());
/// }
/// ```
pub fn channel_messages_info<B: TrBumpListAlloc + AllocatorClone>() -> RpcDataTypeInfo {
    RpcDataTypeInfo::new(BodyCodec::MsgPack)
        .with_request_suffix(<ChannelPost<B> as TrDataTypeId>::DATA_TYPE_ID)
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
    type TestBump =
        bumplist_alloc::BumpListAlloc<bumplist_alloc::BigPage<bumplist_alloc::SegregatedFit>>;

    #[test]
    fn type_info_directions_() {
        let pull = channel_events_info::<TestBump>();
        assert_eq!(
            pull.response_suffix(),
            Some(<ChannelEvent<TestBump> as TrDataTypeId>::DATA_TYPE_ID)
        );
        assert_eq!(pull.request_suffix(), None);
        assert!(pull.accept().is_some());

        let push = channel_messages_info::<TestBump>();
        assert_eq!(
            push.request_suffix(),
            Some(<ChannelPost<TestBump> as TrDataTypeId>::DATA_TYPE_ID)
        );
        assert_eq!(push.response_suffix(), None);
        assert!(push.accept().is_none());
    }
}
