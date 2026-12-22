//! 房间 actor：唯一持有 PEBB 写端，向每个 Pull 订阅者发放独立 reader。
//!
//! # 数据平面
//!
//! - 房间广播数据平面是 `pebb_mq` 的 PEBB（单生产者、多读者）：页大小 16 KiB、上限
//!   64 页、高水位 48 页，hibernator 用 `Blackhole`（demo 不做落盘）。
//! - actor 是唯一写者；每条 `RoomEvent`（聊天消息或 `Ping`）各写一个元素。
//! - `base_reader_` 是 actor 自己保留的 reader，每次写入后立即推进到当前 tail，
//!   因此旧页不会被 base 钉住；`Join` 时从 base `try_clone` 得到同游标的独立 reader，
//!   新订阅者只收到 join 之后的新事件。
//! - `Ping` 由 actor 按固定间隔写入 PEBB，使已断开的 Pull 订阅者在服务端下一次写入
//!   时暴露写错误并退出。
//!
//! # `actor`: the room actor and its PEBB data plane
//!
//! The room actor is the single PEBB writer. It keeps a base reader advanced to the tail
//! after every write, clones independent readers for subscribers from that base, and writes
//! periodic `Ping` events so disconnected Pull subscribers fail on the next write.

use core::mem::MaybeUninit;
use core::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use abs_buff::{
    Demand, TrBuffRead, TrBuffTryRead, TrBuffWrite,
    buffer::{TrConsumerState, TrSegmMut, TrSegmRef},
    x_deps::anylr::some_of::SomeLR,
};
use im_protocol::{ChatMessage, ChatPost, RoomEvent};
use pebb_mq::{
    Blackhole, Pebb, PebbConfig, PebbConsumerError, PebbReader, PebbSegmRef, PebbWriter,
};
use rpc_core_v1::x_deps::{
    abs_cancel::{TrCancellationToken, TrMayCancel},
    abs_mm::CoreAlloc,
    mm_ptr::Shared,
};
use tokio::sync::{mpsc, oneshot};

use crate::config::{K_PEBB_BATCH_ITEMS, K_PEBB_HIGH_WATER, K_PEBB_MAX_PAGES, K_PEBB_PAGE_SIZE};
use crate::error::ImServerError;

/// 房间 PEBB 的共享所有者：`Shared` + `CoreAlloc` 满足 `PebbReader` 克隆与
/// `TryClone` 约定，避免无理由使用 `Arc`。
pub(crate) type RoomPebbShared = Shared<Pebb<RoomEvent, Blackhole, CoreAlloc>, CoreAlloc>;

/// 房间 PEBB 写端类型（actor 独占）。
pub(crate) type RoomWriter = PebbWriter<RoomPebbShared, RoomEvent, Blackhole, CoreAlloc>;

/// 房间 PEBB 读端类型（base reader 与每个订阅者各一份）。
pub(crate) type RoomReader = PebbReader<RoomPebbShared, RoomEvent, Blackhole, CoreAlloc>;

/// PEBB 读段类型。
type RoomSegmRef<'a> = PebbSegmRef<'a, RoomPebbShared, RoomEvent, Blackhole, CoreAlloc>;

/// 一个订阅者的房间事件读端。
///
/// 它持有从 base reader 克隆出的独立 PEBB reader；drop 时 PEBB 会自动归还 reader
/// 槽位并解除对应页引用。
pub(crate) struct RoomSubscription {
    /// 独立 reader，游标起点为 join 时刻的 tail。
    reader_: RoomReader,
}

impl RoomSubscription {
    /// 包装一个独立 reader。
    fn new_(reader_: RoomReader) -> Self {
        RoomSubscription { reader_ }
    }

    /// 取出底层 reader，供 Pull handler 长期读取。
    pub(crate) fn into_reader(self) -> RoomReader {
        self.reader_
    }

    /// 可变借用底层 reader（测试与辅助逻辑使用）。
    #[cfg(test)]
    pub(crate) fn reader_mut(&mut self) -> &mut RoomReader {
        &mut self.reader_
    }
}

/// 发给房间 actor 的命令。
pub(crate) enum RoomCommand {
    /// 申请一个从当前 tail 开始订阅的独立 reader。
    Join {
        /// actor 的回复通道。
        reply_: oneshot::Sender<Result<RoomSubscription, ImServerError>>,
    },

    /// 发布一条聊天消息：actor 分配 `seq` 与 Unix 毫秒时间并写入 PEBB。
    PublishPost {
        /// 客户端提交的消息。
        post_: ChatPost,
        /// actor 的回复通道，携带分配后的完整消息。
        reply_: oneshot::Sender<Result<ChatMessage, ImServerError>>,
    },
}

/// actor 循环里从 `select!` 得到的下一步动作。
enum ActorAction_ {
    /// 处理一条命令。
    Command(RoomCommand),

    /// 写一条 `Ping`。
    Ping,
}

/// 房间 actor：唯一持有 PEBB 写端与推进到 tail 的 base reader。
pub(crate) struct RoomActor {
    /// 唯一的 PEBB 写端。
    writer_: RoomWriter,

    /// 推进到当前 tail 的 base reader；`Join` 从它克隆订阅者 reader。
    base_reader_: RoomReader,

    /// 命令接收端；所有发送端（`ChatHub`）drop 后 actor 退出。
    commands_: mpsc::UnboundedReceiver<RoomCommand>,

    /// 下一个要分配的聊天消息序号。
    next_seq_: u64,

    /// 写入 `Ping` 的间隔。
    ping_interval_: Duration,
}

impl RoomActor {
    /// 构造房间 actor：创建 PEBB、拆出唯一写端与 base reader。
    ///
    /// `ping_interval_` 是写入 `RoomEvent::Ping` 的间隔；生产路径使用
    /// `K_PING_INTERVAL`（约 3 秒），测试可缩短。
    pub(crate) fn new_(
        commands_: mpsc::UnboundedReceiver<RoomCommand>,
        ping_interval_: Duration,
    ) -> Result<Self, ImServerError> {
        let pebb_config = PebbConfig::new(K_PEBB_PAGE_SIZE, K_PEBB_MAX_PAGES)
            .map_err(ImServerError::pebb_config_)?;
        let pebb_config = pebb_config
            .with_high_water(K_PEBB_HIGH_WATER)
            .map_err(ImServerError::pebb_config_)?;
        let pebb = Pebb::<RoomEvent, Blackhole, CoreAlloc>::new_in(
            pebb_config,
            Blackhole::new(),
            CoreAlloc,
        )
        .map_err(ImServerError::pebb_config_)?;
        let shared = Shared::new(pebb, CoreAlloc);
        // SAFETY: `shared` 是本房间 PEBB 唯一的所有者句柄，本函数只调用一次
        // `split_unchecked`，此后写端与 reader（含 `try_clone` 派生）都只通过它
        // 共享访问；不存在弱引用，也不会构造第二个 writer。
        let (writer_, base_reader_) = match unsafe { Pebb::split_unchecked(shared) } {
            Ok(pair) => pair,
            Err(err) => return Err(ImServerError::pebb_read_(err.to_string())),
        };
        Ok(RoomActor {
            writer_,
            base_reader_,
            commands_,
            next_seq_: 0u64,
            ping_interval_,
        })
    }

    /// 运行 actor 循环，直到所有命令发送端被丢弃。
    ///
    /// 循环同时等待命令与 Ping 定时器；`select!` 中命令优先。每条消息或 Ping 写入
    /// PEBB 后都会把 base reader 推进到 tail。
    pub(crate) async fn run_async_(mut self) {
        let mut ticker = tokio::time::interval(self.ping_interval_);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // tokio interval 的第一次 tick 立即完成；先消耗掉，使首条 Ping 在一个间隔之后。
        ticker.tick().await;

        loop {
            let action = tokio::select! {
                biased;
                command = self.commands_.recv() => match command {
                    Some(command) => ActorAction_::Command(command),
                    None => break,
                },
                _ = ticker.tick() => ActorAction_::Ping,
            };

            match action {
                ActorAction_::Command(RoomCommand::Join { reply_ }) => {
                    let result = self.join_async_().await;
                    let _ = reply_.send(result);
                }
                ActorAction_::Command(RoomCommand::PublishPost { post_, reply_ }) => {
                    let result = self.publish_post_async_(post_).await;
                    let _ = reply_.send(result);
                }
                ActorAction_::Ping => {
                    if let Err(err) = write_event_async_(&mut self.writer_, RoomEvent::Ping).await {
                        eprintln!("[im_server] 写入 Ping 失败：{err}");
                        continue;
                    }
                    if let Err(err) = self.advance_base_to_tail_async_().await {
                        eprintln!("[im_server] 推进 base reader 失败：{err}");
                    }
                }
            }
        }
    }

    /// 分配 `seq` 与 Unix 毫秒时间，写入 PEBB，并推进 base reader。
    async fn publish_post_async_(&mut self, post_: ChatPost) -> Result<ChatMessage, ImServerError> {
        self.next_seq_ = self.next_seq_.wrapping_add(1);
        let message_ = ChatMessage {
            seq: self.next_seq_,
            sender: post_.sender,
            text: post_.text,
            timestamp_ms: unix_ms_(),
        };
        write_event_async_(&mut self.writer_, RoomEvent::Message(message_.clone())).await?;
        self.advance_base_to_tail_async_().await?;
        Ok(message_)
    }

    /// 推进 base reader 到当前 tail 后克隆一个独立 reader。
    async fn join_async_(&mut self) -> Result<RoomSubscription, ImServerError> {
        self.advance_base_to_tail_async_().await?;
        let reader_ = self
            .base_reader_
            .try_clone()
            .map_err(|err| ImServerError::pebb_read_(err.to_string()))?;
        Ok(RoomSubscription::new_(reader_))
    }

    /// 把 base reader 推进到当前 tail，返回消费掉的事件数量。
    ///
    /// 先走同步 `try_read`（base 通常就在 tail，刚写入的 hot 页可立即消费）；若同步路径
    /// 读不到但逻辑上仍有未读数据（页已被淘汰），再走异步冷页路径让游标前移。消费到的
    /// 元素按 `RoomEvent` 正常析构，避免克隆元素泄漏。
    async fn advance_base_to_tail_async_(&mut self) -> Result<usize, ImServerError> {
        let mut drained_ = 0usize;
        loop {
            let demand_ = Demand::no_more_than(K_PEBB_BATCH_ITEMS);
            let progressed_ = match self.base_reader_.try_read(&demand_).into_inner() {
                SomeLR::Left(mut segment_) | SomeLR::Both(mut segment_, _) => {
                    drained_ += discard_segment_(&mut segment_);
                    true
                }
                SomeLR::Right(PebbConsumerError::Drained) => false,
                SomeLR::Right(PebbConsumerError::Lost { .. }) => true,
                SomeLR::Right(PebbConsumerError::Closing) => return Ok(drained_),
                SomeLR::Right(err) => return Err(ImServerError::pebb_read_(err.to_string())),
            };
            if progressed_ {
                continue;
            }

            // 同步路径没有可读的 hot 段：若逻辑上仍有剩余，说明页已进入冷页路径，
            // 用异步读取让 reader 游标前移（Blackhole 会返回 `Lost` 并跳过旧页）。
            let remaining_ = match self.base_reader_.consumer_state() {
                Some((remaining_, _closed_)) => remaining_,
                None => 0usize,
            };
            if remaining_ == 0usize {
                return Ok(drained_);
            }
            let demand_ = Demand::no_more_than(K_PEBB_BATCH_ITEMS);
            match self.base_reader_.read_async(&demand_).await.into_inner() {
                SomeLR::Left(mut segment_) | SomeLR::Both(mut segment_, _) => {
                    drained_ += discard_segment_(&mut segment_);
                }
                SomeLR::Right(PebbConsumerError::Lost { .. }) => {}
                SomeLR::Right(PebbConsumerError::Closing) => return Ok(drained_),
                SomeLR::Right(err) => return Err(ImServerError::pebb_read_(err.to_string())),
            }
        }
    }
}

/// 把一条 `RoomEvent` 写入 PEBB（等待写端可写后写入一个元素）。
///
/// `Demand::no_more_than(1)` 保证一次只写一个元素；异步写路径在需要淘汰或等待页帧时
/// 会自动推进，不返回 `Stuffed`。写段 drop 时提交写入计数并唤醒等待的读者。
async fn write_event_async_(
    writer_: &mut RoomWriter,
    event_: RoomEvent,
) -> Result<(), ImServerError> {
    let demand_ = Demand::no_more_than(1usize);
    let mut segment_ = match writer_.write_async(&demand_).await.into_inner() {
        SomeLR::Left(segment_) | SomeLR::Both(segment_, _) => segment_,
        SomeLR::Right(err) => return Err(ImServerError::pebb_write_(err.to_string())),
    };
    // `RoomEvent` 非 `Copy`：用单槽 `MaybeUninit` 源把值 move 进页帧，源槽位搬出后不再
    // 由 `MaybeUninit` 负责析构，drop 责任转交 PEBB 页帧。
    let mut source_ = [MaybeUninit::new(event_)];
    let moved_ = segment_.move_items_from(&source_[..]);
    drop(segment_);
    if moved_ != 1usize {
        // 未搬出的槽位仍持有原始值；这里负责析构，避免错误路径泄漏。
        for slot_ in &mut source_[moved_..] {
            // SAFETY: 前 `moved_` 个槽位已搬出，剩余槽位尚未初始化搬出，仍持有原值。
            unsafe {
                slot_.assume_init_drop();
            }
        }
        return Err(ImServerError::pebb_write_(format!(
            "期望写入 1 个事件，实际写入 {moved_} 个"
        )));
    }
    Ok(())
}

/// 从读段中取出至多一个事件（`move_items_to` 对广播页按克隆复制）。
fn take_one_event_(segment_: &mut RoomSegmRef<'_>) -> Option<RoomEvent> {
    let mut slot_ = [MaybeUninit::<RoomEvent>::uninit()];
    let moved_ = segment_.move_items_to(&mut slot_[..]);
    if moved_ == 0usize {
        return None;
    }
    // SAFETY: `move_items_to` 已把前 `moved_` 个槽位初始化为合法 `RoomEvent`；
    // `moved_` 至多 1，因此 `slot_[0]` 一定已初始化，且只读取一次。
    let event_ = unsafe { slot_[0].assume_init_read() };
    Some(event_)
}

/// 消费并析构读段中的所有元素，返回消费数量。
///
/// 用固定大小栈数组作为目标：`move_items_to` 会克隆到 `MaybeUninit` 槽位，随后用
/// `assume_init_drop` 逐个析构，避免 `String` 等堆资源泄漏。
fn discard_segment_(segment_: &mut RoomSegmRef<'_>) -> usize {
    let mut scratch_: [MaybeUninit<RoomEvent>; K_PEBB_BATCH_ITEMS] =
        core::array::from_fn(|_| MaybeUninit::uninit());
    let moved_ = segment_.move_items_to(&mut scratch_[..]);
    for slot_ in &mut scratch_[..moved_] {
        // SAFETY: `move_items_to` 已把前 `moved_` 个槽位初始化为合法 `RoomEvent`。
        unsafe {
            slot_.assume_init_drop();
        }
    }
    moved_
}

/// 从房间 reader 读取下一条事件。
///
/// 返回值：
/// - `Ok(Some(event))`：读到一条事件（消息或 Ping）；
/// - `Ok(None)`：写端已关闭或读取被取消，Pull 流应正常结束；
/// - `Err(err)`：PEBB 读错误（`Lost` 会跳过旧页后继续，不返回错误）。
///
/// 读取等待经 `may_cancel_with` 附带请求级取消令牌；future 被提前 drop 时 PEBB 的
/// 等待节点会被清理，不会泄漏。
pub(crate) async fn next_event_async<K>(
    reader_: &mut RoomReader,
    cancel_: K,
) -> Result<Option<RoomEvent>, ImServerError>
where
    K: TrCancellationToken,
{
    loop {
        let demand_ = Demand::no_more_than(1usize);
        let some_ = reader_
            .read_async(&demand_)
            .may_cancel_with(cancel_.child_token())
            .await;
        match some_.into_inner() {
            SomeLR::Left(mut segment_) | SomeLR::Both(mut segment_, _) => {
                match take_one_event_(&mut segment_) {
                    Some(event_) => return Ok(Some(event_)),
                    None => continue,
                }
            }
            // 页已被 Blackhole 丢弃：reader 游标已前移到 `next_page`，跳过继续读。
            SomeLR::Right(PebbConsumerError::Lost { .. }) => continue,
            SomeLR::Right(PebbConsumerError::Closing)
            | SomeLR::Right(PebbConsumerError::Cancelled) => {
                return Ok(None);
            }
            SomeLR::Right(PebbConsumerError::Drained) => {
                tokio::task::yield_now().await;
                continue;
            }
            SomeLR::Right(err) => return Err(ImServerError::pebb_read_(err.to_string())),
        }
    }
}

/// 当前 Unix 毫秒时间戳；系统时钟早于 Epoch 时退化为 0。
fn unix_ms_() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration_) => u64::try_from(duration_.as_millis()).unwrap_or(u64::MAX),
        Err(_) => 0u64,
    }
}

#[cfg(test)]
mod tests_ {
    use core::time::Duration;
    use std::future::Future;

    use rpc_core_v1::x_deps::abs_cancel::NonCancellableToken;
    use tokio::time::timeout;

    use super::*;
    use crate::room::ChatHub;

    /// 在独立 `LocalSet` 里启动房间 actor、执行测试动作并等待 actor 退出。
    ///
    /// 房间 actor 的 PEBB 读取 future 是 `!Send` 的，因此测试必须把它投递到本地队列；
    /// 动作结束后 drop `ChatHub` 让 actor 收到通道关闭并自然退出。
    async fn run_room_<F, Fut, T>(ping_interval_: Duration, action_: F) -> T
    where
        F: FnOnce(ChatHub) -> Fut,
        Fut: Future<Output = T>,
    {
        let local_ = tokio::task::LocalSet::new();
        local_
            .run_until(async move {
                let (hub_, actor_) =
                    ChatHub::new_room_with_ping_(ping_interval_).expect("创建房间 actor");
                let actor_task_ = tokio::task::spawn_local(actor_.run_async_());
                let output_ = action_(hub_.clone()).await;
                drop(hub_);
                let _ = actor_task_.await;
                output_
            })
            .await
    }

    /// 测试多个 Pull 订阅者从各自独立 reader 收到同一条聊天消息。
    /// Test that multiple Pull subscribers receive the same chat message from independent
    /// readers.
    ///
    /// - 手段：启动房间 actor，申请两个订阅，发布一条 `ChatPost`，分别用两个 reader 读取
    ///   下一条事件。
    /// - 判断：两个 reader 都读到 `RoomEvent::Message`，内容与 actor 返回的 `ChatMessage`
    ///   完全一致；`seq` 为 1、发送者与正文原样保留、时间戳非零且合理。
    ///
    /// - Means: start the room actor, join two subscriptions, publish one `ChatPost`, and
    ///   read the next event from each reader.
    /// - Verdict: both readers observe `RoomEvent::Message` equal to the actor's
    ///   `ChatMessage`; `seq` is 1, sender/text are preserved, and the timestamp is sane.
    #[tokio::test]
    async fn multi_reader_receives_same_message_() {
        run_room_(Duration::from_secs(3600u64), |hub_| async move {
            let mut sub_a_ = hub_.join_room_().await.expect("订阅 A");
            let mut sub_b_ = hub_.join_room_().await.expect("订阅 B");

            let post_ = ChatPost {
                sender: "alice".to_string(),
                text: "hello room".to_string(),
            };
            let message_ = hub_.publish_post_(post_.clone()).await.expect("发布消息");
            assert_eq!(message_.seq, 1u64);
            assert_eq!(message_.sender, "alice");
            assert_eq!(message_.text, "hello room");
            assert!(message_.timestamp_ms > 0u64, "时间戳应为 Unix 毫秒");

            let expected_ = RoomEvent::Message(message_.clone());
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
        })
        .await;
    }

    /// 测试空闲时 actor 按配置间隔写入 `RoomEvent::Ping`。
    /// Test that an idle room actor writes `RoomEvent::Ping` at the configured interval.
    ///
    /// - 手段：用 20ms 的 Ping 间隔启动 actor，订阅后不发布消息，在超时保护下等待事件。
    /// - 判断：在 2 秒内读到 `RoomEvent::Ping`，且不会读到消息。
    ///
    /// - Means: start the actor with a 20ms ping interval, join without publishing, and wait
    ///   for an event under a timeout.
    /// - Verdict: `RoomEvent::Ping` arrives within two seconds and no message is observed.
    #[tokio::test]
    async fn ping_is_written_when_idle_() {
        run_room_(Duration::from_millis(20u64), |hub_| async move {
            let mut sub_ = hub_.join_room_().await.expect("订阅");
            let event_ = timeout(
                Duration::from_secs(2u64),
                next_event_async(sub_.reader_mut(), NonCancellableToken::new()),
            )
            .await
            .expect("等待 Ping 超时")
            .expect("读取 Ping")
            .expect("应收到事件");
            assert_eq!(event_, RoomEvent::Ping);
        })
        .await;
    }

    /// 测试新订阅者从当前 tail 开始，只收到 join 之后发布的消息。
    /// Test that a new subscriber starts at the current tail and only sees later posts.
    ///
    /// - 手段：先有一个老订阅者并发布 seq=1；再让新订阅者 join；随后发布 seq=2；
    ///   分别从新老 reader 读取。
    /// - 判断：新订阅者第一条事件是 seq=2（没有 seq=1）；老订阅者依次读到 seq=1、seq=2。
    ///
    /// - Means: with an old subscriber present publish seq=1, join a new subscriber, then
    ///   publish seq=2 and read from both readers.
    /// - Verdict: the new subscriber's first event is seq=2 (never seq=1); the old one sees
    ///   seq=1 then seq=2.
    #[tokio::test]
    async fn join_starts_at_tail_() {
        run_room_(Duration::from_secs(3600u64), |hub_| async move {
            let mut old_sub_ = hub_.join_room_().await.expect("老订阅");

            let first_ = hub_
                .publish_post_(ChatPost {
                    sender: "alice".to_string(),
                    text: "before join".to_string(),
                })
                .await
                .expect("发布第一条");
            assert_eq!(first_.seq, 1u64);

            let mut new_sub_ = hub_.join_room_().await.expect("新订阅");

            let second_ = hub_
                .publish_post_(ChatPost {
                    sender: "bob".to_string(),
                    text: "after join".to_string(),
                })
                .await
                .expect("发布第二条");
            assert_eq!(second_.seq, 2u64);

            let new_first_ = next_event_async(new_sub_.reader_mut(), NonCancellableToken::new())
                .await
                .expect("读取新订阅")
                .expect("新订阅应收到事件");
            assert_eq!(new_first_, RoomEvent::Message(second_.clone()));

            let old_first_ = next_event_async(old_sub_.reader_mut(), NonCancellableToken::new())
                .await
                .expect("读取老订阅第一条")
                .expect("老订阅应收到第一条");
            assert_eq!(old_first_, RoomEvent::Message(first_));
            let old_second_ = next_event_async(old_sub_.reader_mut(), NonCancellableToken::new())
                .await
                .expect("读取老订阅第二条")
                .expect("老订阅应收到第二条");
            assert_eq!(old_second_, RoomEvent::Message(second_));
        })
        .await;
    }

    /// 测试没有订阅者时持续发布不会阻塞，且新订阅仍只从 tail 开始。
    /// Test that publishing without subscribers does not block and a later subscriber
    /// still starts at the tail.
    ///
    /// - 手段：不 join 任何订阅者，连续发布超过一页（约 400 条）消息，再 join 并发布一条。
    /// - 判断：发布全部成功且序号单调递增；新订阅者首条事件是最后一条消息。
    ///
    /// - Means: publish more than one page (~400) of messages with no subscribers, then
    ///   join and publish one more.
    /// - Verdict: all publishes succeed with increasing `seq`, and the new subscriber's
    ///   first event is the last message.
    #[tokio::test]
    async fn publish_without_readers_advances_tail_() {
        run_room_(Duration::from_secs(3600u64), |hub_| async move {
            let total_ = 400u64;
            for index_ in 1..=total_ {
                let message_ = hub_
                    .publish_post_(ChatPost {
                        sender: "alice".to_string(),
                        text: format!("msg-{index_}"),
                    })
                    .await
                    .expect("无订阅者时发布应成功");
                assert_eq!(message_.seq, index_);
            }

            let mut sub_ = hub_.join_room_().await.expect("订阅");
            let last_ = hub_
                .publish_post_(ChatPost {
                    sender: "bob".to_string(),
                    text: "last".to_string(),
                })
                .await
                .expect("发布最后一条");
            assert_eq!(last_.seq, total_ + 1u64);

            let event_ = next_event_async(sub_.reader_mut(), NonCancellableToken::new())
                .await
                .expect("读取新订阅")
                .expect("新订阅应收到事件");
            assert_eq!(event_, RoomEvent::Message(last_));
        })
        .await;
    }
}
