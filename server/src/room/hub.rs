//! 应用级聊天服务句柄：向房间 actor 发送 `Join` / `PublishPost` 命令。
//!
//! [`ChatHub`] 只持有命令发送端，可放进 `mptp_serving` 的 `AppServices` 跨连接共享；
//! 房间 actor 本身被投递到本地任务队列上长期运行，独占 PEBB 写端。
//!
//! # `hub`: application-level handle to the room actor
//!
//! `ChatHub` only holds the command sender, so it can live in `AppServices` and be shared
//! across connections while the room actor runs as a local task owning the PEBB writer.

use core::time::Duration;

use im_protocol::{ChatMessage, ChatPost};
use tokio::sync::{mpsc, oneshot};

use crate::config::K_PING_INTERVAL;
use crate::error::ImServerError;
use crate::room::{RoomActor, RoomCommand, RoomSubscription};

/// 应用级聊天服务：向房间 actor 发送命令的句柄。
///
/// 它不持有 PEBB；克隆它只是克隆命令发送端。命令通道关闭（服务端退出）后，
/// `join_room_` / `publish_post_` 返回 [`ImServerError`]。
#[derive(Clone)]
pub(crate) struct ChatHub {
    /// 房间 actor 的命令发送端。
    commands_: mpsc::UnboundedSender<RoomCommand>,
}

impl ChatHub {
    /// 以默认 Ping 间隔创建房间 actor 与命令句柄。
    ///
    /// 返回的 actor 需要由调用者驱动（例如 `scope.spawn_local(actor.run_async_())`）；
    /// 这里不启动任务，便于测试与主服务分别控制调度。
    pub(crate) fn new_room_() -> Result<(ChatHub, RoomActor), ImServerError> {
        Self::new_room_with_ping_(K_PING_INTERVAL)
    }

    /// 以指定 Ping 间隔创建房间 actor 与命令句柄（测试可缩短间隔）。
    pub(crate) fn new_room_with_ping_(
        ping_interval_: Duration,
    ) -> Result<(ChatHub, RoomActor), ImServerError> {
        let (commands_, receiver_) = mpsc::unbounded_channel();
        let actor_ = RoomActor::new_(receiver_, ping_interval_)?;
        Ok((ChatHub { commands_ }, actor_))
    }

    /// 申请一个从当前 tail 开始订阅的独立 PEBB reader。
    ///
    /// 服务端确认命令已由 actor 处理并返回 reader 后才返回；取消（提前 drop 返回的
    /// future）不会泄漏资源，最坏结果是 actor 已创建的 reader 随回复通道关闭被丢弃。
    pub(crate) async fn join_room_(&self) -> Result<RoomSubscription, ImServerError> {
        let (reply_, receiver_) = oneshot::channel();
        self.commands_
            .send(RoomCommand::Join { reply_ })
            .map_err(|_| ImServerError::room_closed_())?;
        receiver_
            .await
            .map_err(|_| ImServerError::reply_channel_closed_())?
    }

    /// 发布一条聊天消息，等待 actor 分配序号与时间并写入 PEBB 后返回。
    ///
    /// 取消（提前 drop 返回的 future）是安全的：消息可能已经被 actor 写入并广播，
    /// 调用方只是不再等待确认；不会产生半写或泄漏。
    pub(crate) async fn publish_post_(&self, post: ChatPost) -> Result<ChatMessage, ImServerError> {
        let (reply_, receiver_) = oneshot::channel();
        self.commands_
            .send(RoomCommand::PublishPost {
                post_: post,
                reply_,
            })
            .map_err(|_| ImServerError::room_closed_())?;
        receiver_
            .await
            .map_err(|_| ImServerError::reply_channel_closed_())?
    }
}
