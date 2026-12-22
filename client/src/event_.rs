//! 客户端向 UI 发出的高层事件。

use im_protocol::ChatMessage;

/// 客户端生命周期与消息事件。
///
/// 事件由后台连接线程按发生顺序写入一条无界通道：
///
/// - 建连、握手并成功打开 Pull 流之后发一次 [`ClientEvent::Connected`]；
/// - 之后每收到一条房间聊天消息发一次 [`ClientEvent::Message`]；
/// - 空闲心跳 `RoomEvent::Ping` 在客户端内部被过滤，不会出现在事件里；
/// - 出现错误时先发 [`ClientEvent::Error`]，随后发 [`ClientEvent::Disconnected`]；
/// - 连接结束（服务端关闭、网络断开或调用方释放连接）发一次 [`ClientEvent::Disconnected`]。
///
/// # Examples
///
/// ```
/// use im_client::ClientEvent;
/// use im_protocol::ChatMessage;
///
/// let message = ChatMessage {
///     seq: 1,
///     sender: "alice".into(),
///     text: "hello".into(),
///     timestamp_ms: 0,
/// };
/// let event = ClientEvent::Message(message);
/// assert!(matches!(event, ClientEvent::Message(_)));
/// assert!(matches!(ClientEvent::Connected, ClientEvent::Connected));
/// ```
#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    /// 已与服务器建立连接，并成功打开 Pull 流。
    Connected,

    /// 收到一条房间聊天消息。
    ///
    /// 服务端广播包含发送者自己发出的消息，因此 UI 不需要本地回显。
    Message(ChatMessage),

    /// 连接、握手或流操作出错；通常随后会收到 [`ClientEvent::Disconnected`]。
    Error(String),

    /// 连接已结束：服务端关闭、网络断开，或调用方释放了 [`crate::ChatConnection`]。
    Disconnected,
}
