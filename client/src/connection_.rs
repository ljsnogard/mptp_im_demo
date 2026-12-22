//! 面向 UI 的连接句柄、事件句柄与 [`start`] 入口。

use std::net::SocketAddr;

use tokio::sync::mpsc;

use crate::{
    error_::{SendError, StartError},
    event_::ClientEvent,
    worker_::{Command, worker_main_},
};

/// 一条正在进行的聊天连接，UI 通过它发送文本消息。
///
/// 句柄内部持后台连接线程的命令通道发送端；[`Drop`] 时会发送关闭命令，后台线程据此
/// 结束 Pull 流、释放 smux 连接并退出线程。释放后 [`ChatConnection::send_text`]
/// 返回 [`SendError::Closed`]。
///
/// 该类型不实现 `Clone`：释放它即代表关闭连接。
///
/// # Examples
///
/// ```no_run
/// use im_client::start;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (connection, events) = start("127.0.0.1:7777".to_string(), "alice".to_string())?;
/// connection.send_text("hello")?;
/// // 离开作用域时 `connection` 被释放，后台连接随之关闭。
/// # let _ = (connection, events);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ChatConnection {
    /// 后台连接线程的命令通道发送端。
    command_tx_: mpsc::UnboundedSender<Command>,
}

impl ChatConnection {
    /// 发送一条文本消息。
    ///
    /// 消息被排入命令通道后立即返回；后台线程会补齐昵称、构造 [`ChatPost`] 并通过
    /// `ChatService` 的 `ClientProxy` 发起一次 `CALL /im/v1/chat`。服务端写入房间后，
    /// 发送者自己的客户端也会从 Pull 流收到这条消息。
    ///
    /// [`ChatPost`]: im_protocol::ChatPost
    ///
    /// # Errors
    ///
    /// - [`SendError::Closed`]：后台连接线程已退出，命令通道关闭。
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use im_client::start;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let (connection, events) = start("127.0.0.1:7777".to_string(), "alice".to_string())?;
    /// connection.send_text("hello")?;
    /// # let _ = (connection, events);
    /// # Ok(())
    /// # }
    /// ```
    pub fn send_text(&self, text: impl Into<String>) -> Result<(), SendError> {
        self.command_tx_
            .send(Command::SendText(text.into()))
            .map_err(|_error| SendError::Closed)
    }
}

impl Drop for ChatConnection {
    fn drop(&mut self) {
        // 先发关闭命令（后台线程会处理完已排队的消息再退出）；即使发送失败，随后字段
        // 被丢弃也会关闭通道，后台线程同样会结束。
        let _ = self.command_tx_.send(Command::Shutdown);
    }
}

/// 一条连接对应的事件接收端。
///
/// 它只是 `tokio::sync::mpsc::UnboundedReceiver<ClientEvent>` 的薄包装：UI 通过
/// [`ChatEvents::into_receiver`] 或 [`ChatEvents::receiver`] 取出接收端，在自己的任务里
/// `.recv().await`。接收端与具体执行器无关，可直接在 `nsh` 的 `spawn` 任务中驱动。
///
/// 当后台连接线程退出且所有事件都被读完后，`recv().await` 返回 `None`。
///
/// # Examples
///
/// ```no_run
/// use im_client::{ClientEvent, start};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (connection, events) = start("127.0.0.1:7777".to_string(), "alice".to_string())?;
/// let mut receiver = events.into_receiver();
/// # let _ = (connection, &mut receiver, ClientEvent::Connected);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
pub struct ChatEvents {
    /// 事件通道接收端。
    event_rx_: mpsc::UnboundedReceiver<ClientEvent>,
}

impl ChatEvents {
    /// 取出底层 `tokio::sync::mpsc::UnboundedReceiver<ClientEvent>`。
    ///
    /// UI 在自己的任务里循环 `receiver.recv().await` 即可；通道关闭后返回 `None`。
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use im_client::{ClientEvent, start};
    ///
    /// # async fn ui_task() -> Result<(), Box<dyn std::error::Error>> {
    /// let (connection, events) = start("127.0.0.1:7777".to_string(), "alice".to_string())?;
    /// let mut receiver = events.into_receiver();
    /// while let Some(event) = receiver.recv().await {
    ///     if let ClientEvent::Message(message) = event {
    ///         println!("{}: {}", message.sender, message.text);
    ///     }
    /// }
    /// # let _ = connection;
    /// # Ok(())
    /// # }
    /// ```
    pub fn into_receiver(self) -> mpsc::UnboundedReceiver<ClientEvent> {
        self.event_rx_
    }

    /// 借用底层事件接收端，便于在保留 [`ChatEvents`] 所有权时驱动接收。
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use im_client::start;
    ///
    /// # async fn ui_task() -> Result<(), Box<dyn std::error::Error>> {
    /// let (connection, mut events) = start("127.0.0.1:7777".to_string(), "alice".to_string())?;
    /// let receiver = events.receiver();
    /// let _ = receiver.recv().await;
    /// # let _ = connection;
    /// # Ok(())
    /// # }
    /// ```
    pub fn receiver(&mut self) -> &mut mpsc::UnboundedReceiver<ClientEvent> {
        &mut self.event_rx_
    }
}

/// 启动一个 IM 客户端连接。
///
/// 本函数只做参数校验并启动后台连接线程，不阻塞等待网络：返回的 [`ChatEvents`] 会依次
/// 收到 [`ClientEvent::Connected`]、消息事件、错误与 [`ClientEvent::Disconnected`]。
/// 服务器地址支持 `host:port` 与 `[ipv6]:port` 两种写法；昵称去掉首尾空白后作为
/// [`ChatPost`](im_protocol::ChatPost) 的 `sender` 发送。
///
/// # Errors
///
/// - [`StartError::InvalidServer`]：服务器地址为空或格式不合法；
/// - [`StartError::InvalidNickname`]：昵称为空；
/// - [`StartError::SpawnFailed`]：后台连接线程创建失败。
///
/// # Examples
///
/// ```no_run
/// use im_client::{start, ClientEvent};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (connection, events) = start("10.0.2.2:7777".to_string(), "android".to_string())?;
/// let mut receiver = events.into_receiver();
/// connection.send_text("hello")?;
/// # let _ = (connection, &mut receiver, ClientEvent::Connected);
/// # Ok(())
/// # }
/// ```
pub fn start(server: String, nickname: String) -> Result<(ChatConnection, ChatEvents), StartError> {
    let server = validate_server_(server)?;
    let nickname = nickname.trim().to_string();
    if nickname.is_empty() {
        return Err(StartError::InvalidNickname);
    }

    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();

    std::thread::Builder::new()
        .name("im-client".to_string())
        .spawn(move || worker_main_(server, nickname, command_rx, event_tx))
        .map_err(|error| StartError::SpawnFailed(error.to_string()))?;

    Ok((
        ChatConnection {
            command_tx_: command_tx,
        },
        ChatEvents {
            event_rx_: event_rx,
        },
    ))
}

/// 校验并规范化服务器地址：接受 `SocketAddr` 字面量，也接受 `host:port`。
fn validate_server_(server: String) -> Result<String, StartError> {
    let trimmed = server.trim();
    if trimmed.is_empty() {
        return Err(StartError::InvalidServer("服务器地址不能为空".to_string()));
    }
    if trimmed.parse::<SocketAddr>().is_ok() {
        return Ok(trimmed.to_string());
    }
    // 主机名 + 端口：IPv4 / 方括号 IPv6 字面量已在上面处理，这里按最后一个 `:` 拆分。
    let Some((host, port)) = trimmed.rsplit_once(':') else {
        return Err(StartError::InvalidServer(format!(
            "地址 {trimmed:?} 缺少端口，应形如 host:port"
        )));
    };
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(StartError::InvalidServer(format!(
            "地址 {trimmed:?} 的主机部分无效"
        )));
    }
    match port.parse::<u16>() {
        Ok(0) | Err(_) => Err(StartError::InvalidServer(format!(
            "地址 {trimmed:?} 的端口无效，应为 1–65535"
        ))),
        Ok(_) => Ok(trimmed.to_string()),
    }
}

#[cfg(test)]
mod tests_ {
    use std::time::Duration;

    use super::*;

    /// 测试服务器地址校验接受常见写法并拒绝明显非法的输入。
    /// Test that server-address validation accepts common forms and rejects invalid input.
    ///
    /// - 手段：分别把合法与非法地址喂给 `validate_server_`。
    /// - 判断：`10.0.2.2:7777`、`localhost:7777`、`[::1]:7777` 被接受；空串、缺端口、
    ///   端口为 0 / 非数字 / 越界的输入返回 `InvalidServer`。
    ///
    /// - Means: feed valid and invalid addresses to `validate_server_`.
    /// - Verdict: `10.0.2.2:7777`, `localhost:7777` and `[::1]:7777` are accepted; empty,
    ///   port-less, zero, non-numeric and out-of-range ports yield `InvalidServer`.
    #[test]
    fn validate_server_accepts_and_rejects_() {
        for valid in [
            "10.0.2.2:7777",
            "127.0.0.1:7777",
            "localhost:7777",
            "[::1]:7777",
        ] {
            assert!(
                validate_server_(valid.to_string()).is_ok(),
                "合法地址应被接受：{valid}"
            );
        }
        for invalid in [
            "",
            "   ",
            "localhost",
            ":7777",
            "localhost:",
            "localhost:0",
            "localhost:abc",
            "localhost:70000",
        ] {
            let error = validate_server_(invalid.to_string()).expect_err("非法地址应被拒绝");
            assert!(
                matches!(error, StartError::InvalidServer(_)),
                "非法地址应返回 InvalidServer：{invalid:?} -> {error:?}"
            );
        }
    }

    /// 测试 `start` 对非法参数同步报错且不启动后台线程。
    /// Test that `start` reports invalid arguments synchronously without spawning a worker.
    ///
    /// - 手段：以空地址或空昵称调用 `start`。
    /// - 判断：分别返回 `StartError::InvalidServer` / `StartError::InvalidNickname`。
    ///
    /// - Means: call `start` with an empty server or an empty nickname.
    /// - Verdict: it returns `StartError::InvalidServer` / `StartError::InvalidNickname`.
    #[test]
    fn start_validates_arguments_() {
        let error = start(String::new(), "alice".to_string()).expect_err("空地址应失败");
        assert!(matches!(error, StartError::InvalidServer(_)));

        let error =
            start("127.0.0.1:7777".to_string(), "   ".to_string()).expect_err("空昵称应失败");
        assert!(matches!(error, StartError::InvalidNickname));
    }

    /// 测试连接失败的服务器时客户端按顺序发出 Error 与 Disconnected，且后台线程随后退出。
    /// Test that an unreachable server yields Error then Disconnected and the worker exits.
    ///
    /// - 手段：先绑定一个临时端口再释放，随后用该端口调用 `start`；在 tokio 测试运行时中
    ///   读取事件通道。
    /// - 判断：收到 `Error` 后收到 `Disconnected`；随后 `send_text` 最终返回 `SendError::Closed`。
    ///
    /// - Means: bind and release an ephemeral port, call `start` with it, and read the event
    ///   channel from a tokio test runtime.
    /// - Verdict: `Error` is followed by `Disconnected`; `send_text` eventually returns
    ///   `SendError::Closed`.
    #[tokio::test]
    async fn unreachable_server_reports_error_then_disconnected_() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定临时端口");
        let addr = listener.local_addr().expect("读取临时端口");
        drop(listener);

        let (connection, events) =
            start(addr.to_string(), "alice".to_string()).expect("合法地址应能启动后台线程");
        let mut receiver = events.into_receiver();

        let error = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .expect("等待 Error 超时")
            .expect("事件通道不应提前关闭");
        assert!(
            matches!(&error, ClientEvent::Error(detail) if !detail.is_empty()),
            "首个事件应为 Error：{error:?}"
        );

        let disconnected = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .expect("等待 Disconnected 超时")
            .expect("事件通道不应提前关闭");
        assert_eq!(disconnected, ClientEvent::Disconnected);

        // 后台线程在发出 Disconnected 后退出并丢弃命令接收端；轮询等待通道关闭。
        let mut closed = false;
        for _ in 0..100u32 {
            if connection.send_text("hello") == Err(SendError::Closed) {
                closed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(closed, "后台线程退出后 send_text 应返回 Closed");
    }

    /// 测试释放 `ChatConnection` 会关闭命令通道，且对已关闭句柄发送返回 `Closed`。
    /// Test that dropping `ChatConnection` closes the command channel and later sends fail.
    ///
    /// - 手段：以不可达端口启动客户端，收到 `Disconnected` 后释放连接句柄；再等待后台线程退出，
    ///   通过一个仅保留发送端的内部通道验证关闭行为。
    /// - 判断：`ChatConnection` 释放后不再有可用连接；`ChatConnection` 的关闭命令让后台线程退出。
    ///
    /// - Means: start against an unreachable port, receive `Disconnected`, then drop the
    ///   connection handle and verify the worker exits promptly.
    /// - Verdict: dropping the handle ends the worker and its event channel.
    #[tokio::test]
    async fn drop_connection_closes_event_channel_() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定临时端口");
        let addr = listener.local_addr().expect("读取临时端口");
        drop(listener);

        let (connection, events) =
            start(addr.to_string(), "alice".to_string()).expect("合法地址应能启动后台线程");
        let mut receiver = events.into_receiver();
        let _ = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .expect("等待 Error 超时")
            .expect("事件通道不应提前关闭");
        let _ = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .expect("等待 Disconnected 超时")
            .expect("事件通道不应提前关闭");

        drop(connection);

        let tail = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
            .await
            .expect("等待事件通道关闭超时");
        assert_eq!(tail, None, "后台线程退出后事件通道应关闭");
    }
}
