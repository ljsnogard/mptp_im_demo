//! 应用级频道句柄表：按需为一个文字频道创建 PEBB actor 并发送命令。
//!
//! [`ChannelHub`] 可放进 `mptp_serving` 的 `AppServices` 跨连接共享；它只持有每个频道
//! 命令队列的发送端与元数据，真正的 PEBB actor 是本地任务。频道 actor 在第一次有人
//! 订阅或发送消息时惰性创建，之后一直存活到进程退出（频道本身不会被删除）。
//!
//! # `hub`: lazily created per-channel actor handles
//!
//! The hub can live in `AppServices` and be shared across connections. It holds each
//! channel's command sender; the PEBB actors are local tasks created on first use.

use core::time::Duration;
use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use abs_art_facade::{TrJoinHandle, TrLocalScope};
use futures::channel::oneshot;
use im_protocol::{ChannelPost, ChatMessage};
use mpmc_chan::{MpmcBuf, MpmcChan};

use crate::{
    ServerBump,
    channel::{ChannelActor, ChannelCommand, ChannelCommandSender, ChannelSubscription},
    config::K_CHANNEL_COMMAND_CAP,
    error::ImServerError,
};

/// 按频道标识索引的命令发送端表。
#[derive(Clone)]
pub(crate) struct ChannelHub {
    /// 频道标识 → 命令队列发送端。
    channels_: Arc<RwLock<HashMap<u64, ChannelCommandSender>>>,

    /// 新频道 actor 的 Ping 间隔。
    ping_interval_: Duration,

    /// 频道 actor 构造消息 DTO 时使用的长期 arena。
    bump_: ServerBump,
}

impl ChannelHub {
    /// 以给定 Ping 间隔构造空句柄表。
    pub(crate) fn new_(ping_interval_: Duration, bump_: ServerBump) -> Self {
        ChannelHub {
            channels_: Arc::new(RwLock::new(HashMap::new())),
            ping_interval_,
            bump_,
        }
    }

    /// 取得（必要时创建）某频道的 actor 命令发送端。
    fn get_or_create_(
        &self,
        room_id_: u64,
        channel_id_: u64,
    ) -> Result<ChannelCommandSender, ImServerError> {
        {
            let guard_ = self
                .channels_
                .read()
                .unwrap_or_else(|poisoned_| poisoned_.into_inner());
            if let Some(sender_) = guard_.get(&channel_id_) {
                return Ok(sender_.clone());
            }
        }
        let mut guard_ = self
            .channels_
            .write()
            .unwrap_or_else(|poisoned_| poisoned_.into_inner());
        if let Some(sender_) = guard_.get(&channel_id_) {
            return Ok(sender_.clone());
        }
        let buffer_: MpmcBuf<ChannelCommand, K_CHANNEL_COMMAND_CAP> = MpmcBuf::new();
        let (sender_, receiver_) =
            MpmcChan::<ChannelCommand, K_CHANNEL_COMMAND_CAP, _, _>::new(buffer_);
        let actor_ = ChannelActor::new_(
            receiver_,
            room_id_,
            channel_id_,
            self.ping_interval_,
            self.bump_.clone(),
        )?;
        let runtime_ = abs_art_facade::default_rt_();
        let scope_ = runtime_.local_scope();
        scope_.spawn_local(actor_.run_async_()).detach();
        guard_.insert(channel_id_, sender_.clone());
        Ok(sender_)
    }

    /// 从当前 tail 开始订阅一个频道，返回独立 reader 的订阅。
    pub(crate) async fn join_channel_async_(
        &self,
        room_id_: u64,
        channel_id_: u64,
    ) -> Result<ChannelSubscription, ImServerError> {
        let command_tx_ = self.get_or_create_(room_id_, channel_id_)?;
        let (reply_, receiver_) = oneshot::channel();
        command_tx_
            .send_async(ChannelCommand::Join { reply_ })
            .await
            .map_err(|_| ImServerError::channel_closed_())?;
        receiver_
            .await
            .map_err(|_| ImServerError::reply_channel_closed_())?
    }

    /// 向某频道发布一条消息，等待 actor 分配序号与时间并写入 PEBB。
    pub(crate) async fn publish_post_async_(
        &self,
        room_id_: u64,
        channel_id_: u64,
        post_: ChannelPost<ServerBump>,
        sender_id_: u64,
        sender_name_: String,
    ) -> Result<ChatMessage<ServerBump>, ImServerError> {
        let command_tx_ = self.get_or_create_(room_id_, channel_id_)?;
        let (reply_, receiver_) = oneshot::channel();
        command_tx_
            .send_async(ChannelCommand::Publish {
                post_,
                sender_id_,
                sender_: sender_name_,
                reply_,
            })
            .await
            .map_err(|_| ImServerError::channel_closed_())?;
        receiver_
            .await
            .map_err(|_| ImServerError::reply_channel_closed_())?
    }
}

#[cfg(test)]
mod tests_ {
    use core::time::Duration;
    use std::time::Duration as StdDuration;

    use abs_cancel::NonCancellableToken;
    use im_protocol::ChannelEvent;

    use super::*;
    use crate::channel::next_event_async;

    /// 测试用 arena（服务端默认策略）。
    fn test_bump_() -> ServerBump {
        crate::serving::types::request_bump_().expect("测试 bump 初始化")
    }

    /// 测试多个 Pull 订阅者从各自独立 reader 收到同一条频道消息。
    /// Test that multiple Pull subscribers receive the same channel message from
    /// independent readers.
    ///
    /// - 手段：启动频道 actor，申请两个订阅，发布一条消息，分别读取两个 reader 的下一
    ///   条事件。
    /// - 判断：两个 reader 都读到 `ChannelEvent::Message`，内容与 actor 返回的消息一致；
    ///   `seq` 为 1，房间/频道/发送者信息保留，时间戳非零。
    ///
    /// - Means: start a channel actor, join two subscriptions, publish one message and read
    ///   the next event from both readers.
    /// - Verdict: both readers observe the same `Message` event with `seq=1` and preserved
    ///   room/channel/sender fields.
    #[compio::test]
    async fn multi_reader_receives_same_message_() {
        let hub_ = ChannelHub::new_(Duration::from_secs(3600u64), test_bump_());
        let mut sub_a_ = hub_.join_channel_async_(3u64, 5u64).await.expect("订阅 A");
        let mut sub_b_ = hub_.join_channel_async_(3u64, 5u64).await.expect("订阅 B");

        let message_ = hub_
            .publish_post_async_(
                3u64,
                5u64,
                ChannelPost {
                    text: abs_str::String::from_str_in("hello channel", test_bump_()),
                },
                7u64,
                "alice".to_string(),
            )
            .await
            .expect("发布消息");
        assert_eq!(message_.seq, 1u64);
        assert_eq!(message_.room_id, 3u64);
        assert_eq!(message_.channel_id, 5u64);
        assert_eq!(message_.sender_id, 7u64);
        assert_eq!(message_.sender.as_str(), "alice");
        assert_eq!(message_.text.as_str(), "hello channel");
        assert!(message_.timestamp_ms > 0u64);

        let expected_ = ChannelEvent::Message(message_.clone());
        let event_a_ = next_event_async(sub_a_.reader_mut(), NonCancellableToken::new())
            .await
            .expect("读取 A")
            .expect("A 应收到消息");
        let event_b_ = next_event_async(sub_b_.reader_mut(), NonCancellableToken::new())
            .await
            .expect("读取 B")
            .expect("B 应收到消息");
        assert_eq!(event_a_, expected_);
        assert_eq!(event_b_, expected_);
    }

    /// 测试空闲时频道 actor 按配置间隔写入 Ping。
    /// Test that an idle channel actor writes Ping at the configured interval.
    ///
    /// - 手段：用 20ms 的 Ping 间隔启动 actor，订阅后不发布消息，在超时保护下等待事件。
    /// - 判断：3 秒内读到 `ChannelEvent::Ping`。
    ///
    /// - Means: use a 20ms ping interval, subscribe without publishing and wait for an
    ///   event under a timeout.
    /// - Verdict: a `Ping` arrives within three seconds.
    #[compio::test]
    async fn ping_is_written_when_idle_() {
        let hub_ = ChannelHub::new_(Duration::from_millis(20u64), test_bump_());
        let mut sub_ = hub_.join_channel_async_(3u64, 5u64).await.expect("订阅");
        let runtime_ = abs_art_facade::default_rt_();
        let event_ = abs_art_facade::TrTime::timeout(
            &runtime_,
            StdDuration::from_secs(3u64),
            next_event_async(sub_.reader_mut(), NonCancellableToken::new()),
        )
        .await
        .expect("等待 Ping 超时")
        .expect("读取 Ping")
        .expect("应收到事件");
        assert_eq!(event_, ChannelEvent::Ping);
    }

    /// 测试新订阅者从当前 tail 开始，只收到 join 之后发布的消息。
    /// Test that a new subscriber starts at the tail and only sees later messages.
    ///
    /// - 手段：先有老订阅者并发布 seq=1；再让新订阅者 join；随后发布 seq=2；分别从新老
    ///   reader 读取。
    /// - 判断：新订阅者第一条事件是 seq=2（没有 seq=1）；老订阅者依次读到 seq=1、seq=2。
    ///
    /// - Means: publish seq=1 with an old subscriber present, join a new subscriber,
    ///   publish seq=2, then read from both readers.
    /// - Verdict: the new subscriber's first event is seq=2 (never seq=1); the old one sees
    ///   seq=1 then seq=2.
    #[compio::test]
    async fn join_starts_at_tail_() {
        let hub_ = ChannelHub::new_(Duration::from_secs(3600u64), test_bump_());
        let mut old_sub_ = hub_.join_channel_async_(3u64, 5u64).await.expect("老订阅");

        let first_ = hub_
            .publish_post_async_(
                3u64,
                5u64,
                ChannelPost {
                    text: abs_str::String::from_str_in("before join", test_bump_()),
                },
                7u64,
                "alice".to_string(),
            )
            .await
            .expect("发布第一条");
        assert_eq!(first_.seq, 1u64);

        let mut new_sub_ = hub_.join_channel_async_(3u64, 5u64).await.expect("新订阅");
        let second_ = hub_
            .publish_post_async_(
                3u64,
                5u64,
                ChannelPost {
                    text: abs_str::String::from_str_in("after join", test_bump_()),
                },
                7u64,
                "alice".to_string(),
            )
            .await
            .expect("发布第二条");
        assert_eq!(second_.seq, 2u64);

        let old_first_ = next_event_async(old_sub_.reader_mut(), NonCancellableToken::new())
            .await
            .expect("读取老订阅第一条")
            .expect("应有事件");
        assert_eq!(old_first_, ChannelEvent::Message(first_));
        let old_second_ = next_event_async(old_sub_.reader_mut(), NonCancellableToken::new())
            .await
            .expect("读取老订阅第二条")
            .expect("应有事件");
        assert_eq!(old_second_, ChannelEvent::Message(second_.clone()));

        let new_first_ = next_event_async(new_sub_.reader_mut(), NonCancellableToken::new())
            .await
            .expect("读取新订阅第一条")
            .expect("应有事件");
        assert_eq!(new_first_, ChannelEvent::Message(second_));
    }
}
