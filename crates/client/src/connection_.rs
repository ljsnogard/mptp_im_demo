//! 面向 UI 的连接句柄、事件句柄与 [`start`] 入口。

use core::fmt;

use im_protocol::ChannelKind;

use crate::{
    error_::{SendError, StartError},
    proxy_::{StartOptions, split_host_port_},
    queue_::{
        CommandReceiver, CommandSender, EventReceiver, EventSender, command_channel_,
        event_channel_,
    },
    worker_::{Command, worker_main_},
};

/// 一条正在进行的 IM 连接，UI 通过它提交认证、房间/频道与消息操作。
///
/// 句柄内部持后台连接线程的命令通道发送端；[`Drop`] 时会发送关闭命令，后台线程据此
/// 中止当前频道的 Pull/Push 任务、释放 smux 连接并退出线程。释放后各方法返回
/// [`SendError::Closed`]。
///
/// 所有方法都是非阻塞的：命令成功入队即返回，结果或错误通过 [`ChatEvents`] 事件异步
/// 通知 UI。
///
/// # Examples
///
/// ```no_run
/// use im_client::start;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (connection, events) = start("127.0.0.1:7777".to_string())?;
/// connection.login("alice", "password123")?;
/// # let _ = (connection, events);
/// # Ok(())
/// # }
/// ```
pub struct ChatConnection {
    /// 后台连接线程的命令通道发送端。
    command_tx_: CommandSender,
}

impl fmt::Debug for ChatConnection {
    fn fmt(&self, f_: &mut fmt::Formatter<'_>) -> fmt::Result {
        f_.debug_struct("ChatConnection").finish_non_exhaustive()
    }
}

impl ChatConnection {
    /// 提交一个命令；队列满返回 [`SendError::Busy`]，线程退出返回 [`SendError::Closed`]。
    fn submit_(&self, command_: Command) -> Result<(), SendError> {
        self.command_tx_
            .try_send(command_)
            .map_err(|error_| match error_ {
                mpmc_chan::TrySendError::Full(_) => SendError::Busy,
                mpmc_chan::TrySendError::Closed(_) => SendError::Closed,
            })
    }

    /// 注册新用户并自动登录。
    pub fn register(
        &self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<(), SendError> {
        self.submit_(Command::Register {
            username_: username.into(),
            password_: password.into(),
        })
    }

    /// 用用户名与密码登录。
    pub fn login(
        &self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Result<(), SendError> {
        self.submit_(Command::Login {
            username_: username.into(),
            password_: password.into(),
        })
    }

    /// 注销当前用户（撤销该用户的全部会话）。
    pub fn logout(&self) -> Result<(), SendError> {
        self.submit_(Command::Logout)
    }

    /// 请求刷新房间列表。
    pub fn list_rooms(&self) -> Result<(), SendError> {
        self.submit_(Command::ListRooms)
    }

    /// 创建房间（自动生成默认文字/语音频道并加入）。
    pub fn create_room(&self, name: impl Into<String>) -> Result<(), SendError> {
        self.submit_(Command::CreateRoom { name_: name.into() })
    }

    /// 加入房间。
    pub fn join_room(&self, room_id: u64) -> Result<(), SendError> {
        self.submit_(Command::JoinRoom { room_id_: room_id })
    }

    /// 离开房间。
    pub fn leave_room(&self, room_id: u64) -> Result<(), SendError> {
        self.submit_(Command::LeaveRoom { room_id_: room_id })
    }

    /// 在房间内创建频道（文字或语音）。
    pub fn create_channel(
        &self,
        room_id: u64,
        name: impl Into<String>,
        kind: ChannelKind,
    ) -> Result<(), SendError> {
        self.submit_(Command::CreateChannel {
            room_id_: room_id,
            name_: name.into(),
            kind_: kind,
        })
    }

    /// 监听一个文字频道（会自动停止上一个被监听的频道）。
    ///
    /// 后台为该频道打开一条 `Pull` 事件流与一条 `Push` 发送流；成功时发出
    /// [`crate::ClientEvent::ChannelSubscribed`]。
    pub fn watch_channel(&self, room_id: u64, channel_id: u64) -> Result<(), SendError> {
        self.submit_(Command::WatchChannel {
            room_id_: room_id,
            channel_id_: channel_id,
        })
    }

    /// 取消监听当前文字频道（不会影响服务端广播给其它订阅者）。
    pub fn unwatch_channel(&self) -> Result<(), SendError> {
        self.submit_(Command::UnwatchChannel)
    }

    /// 向当前被监听的文字频道发送一条消息。
    pub fn send_message(&self, text: impl Into<String>) -> Result<(), SendError> {
        self.submit_(Command::SendMessage { text_: text.into() })
    }
}

impl Drop for ChatConnection {
    fn drop(&mut self) {
        // 先发关闭命令（后台线程会收尾并退出）；即使队列满或发送失败，随后字段被丢弃
        // 也会关闭命令通道，后台线程同样会结束。
        let _ = self.command_tx_.try_send(Command::Shutdown);
    }
}

/// 一条连接对应的事件接收端。
///
/// 它包装 `mpmc_chan::Receiver<ClientEvent>`：UI 通过 [`ChatEvents::into_receiver`] 或
/// [`ChatEvents::receiver`] 取出接收端，在自己的任务里 `.recv_async().await`。接收端与
/// 具体执行器无关，可直接在 `nsh` 的 `spawn` 任务中驱动。
///
/// # Examples
///
/// ```no_run
/// use im_client::start;
///
/// # async fn ui_task() -> Result<(), Box<dyn std::error::Error>> {
/// let (connection, events) = start("127.0.0.1:7777".to_string())?;
/// let receiver = events.into_receiver();
/// let _ = receiver.recv_async().await;
/// # let _ = connection;
/// # Ok(())
/// # }
/// ```
pub struct ChatEvents {
    /// 事件通道接收端。
    event_rx_: EventReceiver,
}

impl fmt::Debug for ChatEvents {
    fn fmt(&self, f_: &mut fmt::Formatter<'_>) -> fmt::Result {
        f_.debug_struct("ChatEvents").finish_non_exhaustive()
    }
}

impl ChatEvents {
    /// 取出底层 `mpmc_chan::Receiver<ClientEvent>`。
    ///
    /// UI 在自己的任务里循环 `receiver.recv_async().await` 即可；通道关闭后返回
    /// `RecvError::Closed`。
    pub fn into_receiver(self) -> EventReceiver {
        self.event_rx_
    }

    /// 借用底层事件接收端，便于在保留 [`ChatEvents`] 所有权时驱动接收。
    pub fn receiver(&mut self) -> &mut EventReceiver {
        &mut self.event_rx_
    }
}

/// 启动一个 IM 客户端连接。
///
/// 本函数只做参数校验并启动后台连接线程，不阻塞等待网络：返回的 [`ChatEvents`] 会依次
/// 收到 [`crate::ClientEvent::Connected`]、认证/房间/消息事件、错误与
/// [`crate::ClientEvent::Disconnected`]。建连后需要由 UI 调用 [`ChatConnection::login`]
/// 或 [`ChatConnection::register`] 完成认证。
///
/// # Errors
///
/// - [`StartError::InvalidServer`]：服务器地址为空或格式不合法；
/// - [`StartError::SpawnFailed`]：后台连接线程创建失败。
///
/// # Examples
///
/// ```no_run
/// use im_client::{ClientEvent, start};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (connection, events) = start("10.0.2.2:7777".to_string())?;
/// let receiver = events.into_receiver();
/// connection.login("alice", "password123")?;
/// # let _ = (receiver, ClientEvent::Connected);
/// # Ok(())
/// # }
/// ```
pub fn start(server: String) -> Result<(ChatConnection, ChatEvents), StartError> {
    start_with_options(server, StartOptions::new())
}

/// 按 [`StartOptions`] 启动一个 IM 客户端连接，可配置 SOCKS5 代理。
///
/// 这是 [`start`] 的可配置版本：`start` 等价于使用默认的 [`StartOptions`]（直连服务器）。
/// 返回的 [`ChatEvents`] 事件顺序与 [`start`] 相同；经代理连接失败时，`Error` 事件会写明
/// 代理地址或 SOCKS5 握手错误。代理握手与直连一样受建连超时限制。
///
/// # Errors
///
/// - [`StartError::InvalidServer`]：服务器地址为空或格式不合法；
/// - [`StartError::InvalidProxy`]：SOCKS5 代理地址、端口或凭据无效；
/// - [`StartError::SpawnFailed`]：后台连接线程创建失败。
///
/// # Examples
///
/// ```no_run
/// use im_client::{Socks5Proxy, StartOptions, start_with_options};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let options = StartOptions::new().socks5(Socks5Proxy::new("127.0.0.1", 1080));
/// let (connection, events) = start_with_options("127.0.0.1:7777".to_string(), options)?;
/// connection.login("alice", "password123")?;
/// # let _ = (connection, events);
/// # Ok(())
/// # }
/// ```
pub fn start_with_options(
    server: String,
    options: StartOptions,
) -> Result<(ChatConnection, ChatEvents), StartError> {
    let server = validate_server_(server)?;
    if let Some(proxy_) = options.proxy() {
        proxy_.validate_()?;
    }

    let (command_tx, command_rx): (CommandSender, CommandReceiver) = command_channel_();
    let (event_tx, event_rx): (EventSender, EventReceiver) = event_channel_();

    std::thread::Builder::new()
        .name("im-client".to_string())
        .spawn(move || worker_main_(server, options, command_rx, event_tx))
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
    split_host_port_(trimmed).map_err(StartError::InvalidServer)?;
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests_ {
    use std::time::Duration;

    use abs_art_facade::default_rt_;

    use super::*;

    /// 测试服务器地址校验接受常见写法并拒绝明显非法的输入。
    /// Test that server-address validation accepts common forms and rejects invalid input.
    ///
    /// - 手段：分别把合法与非法地址喂给 `validate_server_`。
    /// - 判断：`10.0.2.2:7777`、`localhost:7777`、`[::1]:7777` 被接受；空串、缺端口、
    ///   端口为 0 / 非数字 / 越界的输入返回 `InvalidServer`。
    ///
    /// - Means: feed valid and invalid addresses to `validate_server_`.
    /// - Verdict: valid forms are accepted; empty, port-less, zero, non-numeric and
    ///   out-of-range ports yield `InvalidServer`.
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

    /// 测试连接不可达服务器时客户端按顺序发出 Error 与 Disconnected，且后台线程随后退出。
    /// Test that an unreachable server yields Error then Disconnected and the worker exits.
    ///
    /// - 手段：先绑定一个临时端口再释放，随后用该端口调用 `start`；在 compio 测试运行时中
    ///   等待事件通道。
    /// - 判断：收到 `Error` 后收到 `Disconnected`；随后连接句柄上的操作最终返回
    ///   `SendError::Closed`。
    ///
    /// - Means: bind and release an ephemeral port, call `start` with it, then read the
    ///   event channel from a compio test runtime.
    /// - Verdict: `Error` is followed by `Disconnected`; a later operation eventually
    ///   returns `SendError::Closed`.
    #[compio::test]
    async fn unreachable_server_reports_error_then_disconnected_() {
        let listener_ = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定临时端口");
        let addr_ = listener_.local_addr().expect("读取临时端口");
        drop(listener_);

        let (connection_, events_) = start(addr_.to_string()).expect("合法地址应能启动后台线程");
        let receiver_ = events_.into_receiver();

        let error_ =
            abs_art_facade::TrTime::timeout(&default_rt_(), Duration::from_secs(10u64), async {
                receiver_.recv_async().await
            })
            .await
            .expect("等待 Error 超时")
            .expect("事件通道不应提前关闭");
        assert!(
            matches!(&error_, crate::ClientEvent::Error(detail_) if !detail_.is_empty()),
            "首个事件应为 Error：{error_:?}"
        );

        let disconnected_ =
            abs_art_facade::TrTime::timeout(&default_rt_(), Duration::from_secs(10u64), async {
                receiver_.recv_async().await
            })
            .await
            .expect("等待 Disconnected 超时")
            .expect("事件通道不应提前关闭");
        assert_eq!(disconnected_, crate::ClientEvent::Disconnected);

        // 后台线程在发出 Disconnected 后退出并丢弃命令接收端；轮询等待通道关闭。
        let mut closed_ = false;
        for _ in 0..100u32 {
            if connection_.list_rooms() == Err(SendError::Closed) {
                closed_ = true;
                break;
            }
            abs_art_facade::TrDelay::delay(&default_rt_(), Duration::from_millis(20u64)).await;
        }
        assert!(closed_, "后台线程退出后提交操作应返回 Closed");
    }

    /// 测试释放 `ChatConnection` 会关闭事件通道。
    /// Test that dropping `ChatConnection` closes the event channel.
    ///
    /// - 手段：以不可达端口启动客户端，收到 `Disconnected` 后释放连接句柄，继续读取事件。
    /// - 判断：事件通道最终返回 `Closed`（`recv_async` 报错）。
    ///
    /// - Means: start against an unreachable port, receive `Disconnected`, drop the
    ///   connection handle and keep reading the event channel.
    /// - Verdict: the event channel eventually reports `Closed`.
    #[compio::test]
    async fn drop_connection_closes_event_channel_() {
        let listener_ = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定临时端口");
        let addr_ = listener_.local_addr().expect("读取临时端口");
        drop(listener_);

        let (connection_, events_) = start(addr_.to_string()).expect("合法地址应能启动后台线程");
        let receiver_ = events_.into_receiver();
        let _ =
            abs_art_facade::TrTime::timeout(&default_rt_(), Duration::from_secs(10u64), async {
                receiver_.recv_async().await
            })
            .await
            .expect("等待 Error 超时");
        let _ =
            abs_art_facade::TrTime::timeout(&default_rt_(), Duration::from_secs(10u64), async {
                receiver_.recv_async().await
            })
            .await
            .expect("等待 Disconnected 超时");

        drop(connection_);

        let tail_ =
            abs_art_facade::TrTime::timeout(&default_rt_(), Duration::from_secs(10u64), async {
                receiver_.recv_async().await
            })
            .await
            .expect("等待事件通道关闭超时");
        assert!(tail_.is_err(), "后台线程退出后事件通道应关闭");
    }

    /// 测试 `start` 对非法地址同步报错且不启动后台线程。
    /// Test that `start` reports an invalid address synchronously without spawning a worker.
    ///
    /// - 手段：以空地址调用 `start`。
    /// - 判断：返回 `StartError::InvalidServer`。
    ///
    /// - Means: call `start` with an empty address.
    /// - Verdict: it returns `StartError::InvalidServer`.
    #[test]
    fn start_validates_arguments_() {
        let error = start(String::new()).expect_err("空地址应失败");
        assert!(matches!(error, StartError::InvalidServer(_)));
    }

    /// 测试 `start_with_options` 在启动后台线程前拒绝非法 SOCKS5 代理配置。
    /// Test that `start_with_options` rejects an invalid SOCKS5 proxy before spawning a worker.
    ///
    /// - 手段：构造端口为 0 的代理并调用 `start_with_options`。
    /// - 判断：立即返回 `StartError::InvalidProxy`。
    ///
    /// - Means: construct a proxy with port 0 and call `start_with_options`.
    /// - Verdict: it immediately returns `StartError::InvalidProxy`.
    #[test]
    fn start_with_options_validates_proxy_() {
        let error_ = start_with_options(
            "127.0.0.1:7777".to_string(),
            StartOptions::new().socks5(crate::Socks5Proxy::new("127.0.0.1", 0)),
        )
        .expect_err("端口 0 的代理应被拒绝");
        assert!(
            matches!(error_, StartError::InvalidProxy(_)),
            "应返回 InvalidProxy：{error_:?}"
        );
    }
}
