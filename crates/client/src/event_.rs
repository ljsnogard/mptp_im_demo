//! 客户端向 UI 发出的高层事件。

use im_protocol::{ChatMessage, RoomInfo, UserInfo};

use crate::ClientBump;

/// 客户端生命周期、认证、房间/频道与消息事件。
///
/// 事件由后台连接线程按发生顺序写入一条有界 `mpmc-chan` 通道：
///
/// - 建连并握手成功后发一次 [`ClientEvent::Connected`]；
/// - 登录/注册成功发 [`ClientEvent::Authenticated`]，随后自动列出房间并发
///   [`ClientEvent::RoomsUpdated`]；
/// - 监听某个文字频道成功发 [`ClientEvent::ChannelSubscribed`]，之后该频道的新消息发
///   [`ClientEvent::Message`]；空闲 `Ping` 在客户端内部被过滤；
/// - 注销成功发 [`ClientEvent::LoggedOut`]；
/// - 出现错误时发 [`ClientEvent::Error`]（连接通常仍可继续使用）；
/// - 连接结束（服务端关闭、网络断开或调用方释放连接）发一次
///   [`ClientEvent::Disconnected`]。
///
/// # Examples
///
/// ```
/// use im_client::ClientEvent;
///
/// let event = ClientEvent::Connected;
/// assert!(matches!(event, ClientEvent::Connected));
/// ```
#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    /// 已与服务器建立连接并完成 smux 握手（尚未认证）。
    Connected,

    /// 登录或注册成功，附带当前用户信息。
    Authenticated(UserInfo<ClientBump>),

    /// 房间列表已刷新（登录后、创建/加入/离开房间、创建频道后）。
    RoomsUpdated(Vec<RoomInfo<ClientBump>>),

    /// 已开始监听某个文字频道的事件流与发送流。
    ChannelSubscribed {
        /// 房间标识。
        room_id: u64,
        /// 频道标识。
        channel_id: u64,
    },

    /// 收到一条文字频道消息。
    ///
    /// 消息自带房间/频道/发送者信息，UI 可按频道归档。
    Message(ChatMessage<ClientBump>),

    /// 已注销，客户端不再携带认证 token。
    LoggedOut,

    /// 一次操作或流读取出错；通常连接仍然可用。
    Error(String),

    /// 连接已结束：服务端关闭、网络断开，或调用方释放了 [`crate::ChatConnection`]。
    Disconnected,
}
