//! 文字频道 actor：唯一持有该频道 PEBB 的写端，向每个 Pull 订阅者发放独立 reader。
//!
//! # 数据平面
//!
//! - 每个文字频道有自己独立的 `pebb_mq` PEBB（单生产者、多读者）：页大小 16 KiB、上限
//!   64 页、高水位 48 页，hibernator 用 `Blackhole`（聊天记录不落盘）。
//! - actor 是唯一写者；每条 `ChannelEvent`（聊天消息或 `Ping`）各写一个元素。
//! - `base_reader_` 是 actor 自己保留的 reader，每次写入后立即推进到当前 tail，因此旧页
//!   不会被 base 钉住；`Join` 时从 base `try_clone` 得到同游标的独立 reader，新订阅者
//!   只收到 join 之后的新事件。
//! - `Ping` 由 actor 按固定间隔写入 PEBB，使已断开的 Pull 订阅者在服务端下一次写入时
//!   暴露写错误并退出。
//!
//! # `actor`: the per-channel PEBB actor
//!
//! Each text channel owns its own PEBB. The actor is the only writer and hands every Pull
//! subscriber an independent reader cloned from a base reader kept at the tail.

use core::{mem::MaybeUninit, time::Duration};
use std::time::{SystemTime, UNIX_EPOCH};

use abs_buff::{
    Demand, TrBuffRead, TrBuffTryRead, TrBuffWrite,
    buffer::{TrConsumerState, TrSegmMut, TrSegmRef},
};
use abs_cancel::{NonCancellableToken, TrCancellationToken, TrMayCancel};
use abs_mm::CoreAlloc;
use anylr::some_of::SomeLR;
use futures::channel::oneshot;
use im_protocol::{ChannelEvent, ChannelPost, ChatMessage};
use mm_ptr::Shared;
use mpmc_chan::{DefaultConfig, MpmcBuf, Receiver, Sender};
use pebb_mq::{
    Blackhole, Pebb, PebbConfig, PebbConsumerError, PebbReader, PebbSegmRef, PebbWriter,
};

use crate::{
    ServerBump,
    config::{
        K_CHANNEL_COMMAND_CAP, K_PEBB_BATCH_ITEMS, K_PEBB_HIGH_WATER, K_PEBB_MAX_PAGES,
        K_PEBB_PAGE_SIZE,
    },
    error::ImServerError,
};

/// 频道 PEBB 的共享所有者：`Shared` + `CoreAlloc` 满足 `PebbReader` 克隆与
/// `TryClone` 约定，避免无理由使用 `Arc`。
pub(crate) type ChannelPebbShared =
    Shared<Pebb<ChannelEvent<ServerBump>, Blackhole, CoreAlloc>, CoreAlloc>;

/// 频道 PEBB 写端类型（actor 独占）。
pub(crate) type ChannelWriter =
    PebbWriter<ChannelPebbShared, ChannelEvent<ServerBump>, Blackhole, CoreAlloc>;

/// 频道 PEBB 读端类型（base reader 与每个订阅者各一份）。
pub(crate) type ChannelReader =
    PebbReader<ChannelPebbShared, ChannelEvent<ServerBump>, Blackhole, CoreAlloc>;

/// PEBB 读段类型。
type ChannelSegmRef<'a> =
    PebbSegmRef<'a, ChannelPebbShared, ChannelEvent<ServerBump>, Blackhole, CoreAlloc>;

/// 一个订阅者的频道事件读端。
///
/// 它持有从 base reader 克隆出的独立 PEBB reader；drop 时 PEBB 会自动归还 reader
/// 槽位并解除对应页引用。
pub(crate) struct ChannelSubscription {
    /// 独立 reader，游标起点为 join 时刻的 tail。
    reader_: ChannelReader,
}

impl ChannelSubscription {
    /// 包装一个独立 reader。
    fn new_(reader_: ChannelReader) -> Self {
        ChannelSubscription { reader_ }
    }

    /// 取出底层 reader，供 Pull handler 长期读取。
    pub(crate) fn into_reader(self) -> ChannelReader {
        self.reader_
    }

    /// 可变借用底层 reader（测试使用）。
    #[cfg(test)]
    pub(crate) fn reader_mut(&mut self) -> &mut ChannelReader {
        &mut self.reader_
    }
}

/// 发给频道 actor 的命令。
pub(crate) enum ChannelCommand {
    /// 申请一个从当前 tail 开始订阅的独立 reader。
    Join {
        /// actor 的回复通道。
        reply_: oneshot::Sender<Result<ChannelSubscription, ImServerError>>,
    },

    /// 发布一条频道消息：actor 分配 `seq` 与 Unix 毫秒时间并写入 PEBB。
    Publish {
        /// 客户端提交的消息正文。
        post_: ChannelPost<ServerBump>,
        /// 通过认证的发送者用户标识。
        sender_id_: u64,
        /// 通过认证的发送者用户名。
        sender_: String,
        /// actor 的回复通道，携带分配后的完整消息。
        reply_: oneshot::Sender<Result<ChatMessage<ServerBump>, ImServerError>>,
    },
}

/// 频道命令队列发送端类型。
pub(crate) type ChannelCommandSender = Sender<
    'static,
    ChannelCommand,
    K_CHANNEL_COMMAND_CAP,
    MpmcBuf<ChannelCommand, K_CHANNEL_COMMAND_CAP>,
    DefaultConfig,
>;

/// 频道命令队列接收端类型。
type ChannelCommandReceiver = Receiver<
    'static,
    ChannelCommand,
    K_CHANNEL_COMMAND_CAP,
    MpmcBuf<ChannelCommand, K_CHANNEL_COMMAND_CAP>,
    DefaultConfig,
>;

/// 文字频道 actor：唯一持有 PEBB 写端与推进到 tail 的 base reader。
pub(crate) struct ChannelActor {
    /// 唯一的 PEBB 写端。
    writer_: ChannelWriter,

    /// 推进到当前 tail 的 base reader；`Join` 从它克隆订阅者 reader。
    base_reader_: ChannelReader,

    /// 命令接收端；所有发送端 drop 后 actor 退出。
    commands_: ChannelCommandReceiver,

    /// 所属房间标识。
    room_id_: u64,

    /// 所属频道标识。
    channel_id_: u64,

    /// 下一个要分配的消息序号。
    next_seq_: u64,

    /// 写入 `Ping` 的间隔。
    ping_interval_: Duration,

    /// 构造频道消息 DTO 时使用的长期 arena。
    bump_: ServerBump,
}

impl ChannelActor {
    /// 构造频道 actor：创建 PEBB、拆出唯一写端与 base reader。
    pub(crate) fn new_(
        commands_: ChannelCommandReceiver,
        room_id_: u64,
        channel_id_: u64,
        ping_interval_: Duration,
        bump_: ServerBump,
    ) -> Result<Self, ImServerError> {
        let pebb_config_ = PebbConfig::new(K_PEBB_PAGE_SIZE, K_PEBB_MAX_PAGES)
            .map_err(ImServerError::pebb_config_)?;
        let pebb_config_ = pebb_config_
            .with_high_water(K_PEBB_HIGH_WATER)
            .map_err(ImServerError::pebb_config_)?;
        let pebb_ = Pebb::<ChannelEvent<ServerBump>, Blackhole, CoreAlloc>::new_in(
            pebb_config_,
            Blackhole::new(),
            CoreAlloc,
        )
        .map_err(ImServerError::pebb_config_)?;
        let shared_ = Shared::new(pebb_, CoreAlloc);
        // SAFETY: `shared_` 是本频道 PEBB 唯一的所有者句柄，本函数只调用一次
        // `split_unchecked`，此后写端与 reader（含 `try_clone` 派生）都只通过它共享
        // 访问；不存在弱引用，也不会构造第二个 writer。
        let (writer_, base_reader_) = match unsafe { Pebb::split_unchecked(shared_) } {
            Ok(pair_) => pair_,
            Err(err_) => return Err(ImServerError::pebb_read_(err_.to_string())),
        };
        Ok(ChannelActor {
            writer_,
            base_reader_,
            commands_,
            room_id_,
            channel_id_,
            next_seq_: 0u64,
            ping_interval_,
            bump_,
        })
    }

    /// 运行 actor 循环，直到所有命令发送端被丢弃。
    ///
    /// 循环同时等待命令与 Ping 延迟；命令优先（`futures::future::select` 在两者同时就绪
    /// 时按参数顺序返回）。每条消息或 Ping 写入 PEBB 后都会把 base reader 推进到 tail。
    pub(crate) async fn run_async_(self) {
        let ChannelActor {
            mut writer_,
            mut base_reader_,
            commands_,
            room_id_,
            channel_id_,
            mut next_seq_,
            ping_interval_,
            bump_,
        } = self;
        let runtime_ = abs_art_facade::default_rt_();
        let mut recv_future_ = Box::pin(
            commands_
                .recv_async()
                .may_cancel_with(NonCancellableToken::new()),
        );
        loop {
            let delay_future_ = Box::pin(abs_art_facade::TrDelay::delay(&runtime_, ping_interval_));
            match futures::future::select(recv_future_, delay_future_).await {
                futures::future::Either::Left((command_, _delay_)) => match command_ {
                    Ok(command_) => {
                        handle_command_async_(
                            &mut writer_,
                            &mut base_reader_,
                            &mut next_seq_,
                            room_id_,
                            channel_id_,
                            &bump_,
                            command_,
                        )
                        .await;
                    }
                    Err(_) => break,
                },
                futures::future::Either::Right(((), recv_back_)) => {
                    recv_future_ = recv_back_;
                    if let Err(err_) = write_event_async_(&mut writer_, ChannelEvent::Ping).await {
                        eprintln!("[im_server] 频道 {channel_id_} 写入 Ping 失败：{err_}");
                        continue;
                    }
                    if let Err(err_) = advance_base_to_tail_async_(&mut base_reader_).await {
                        eprintln!("[im_server] 频道 {channel_id_} 推进 base reader 失败：{err_}");
                    }
                    continue;
                }
            }
            recv_future_ = Box::pin(
                commands_
                    .recv_async()
                    .may_cancel_with(NonCancellableToken::new()),
            );
        }
    }
}

/// 处理一条命令并回包。
async fn handle_command_async_(
    writer_: &mut ChannelWriter,
    base_reader_: &mut ChannelReader,
    next_seq_: &mut u64,
    room_id_: u64,
    channel_id_: u64,
    bump_: &ServerBump,
    command_: ChannelCommand,
) {
    match command_ {
        ChannelCommand::Join { reply_ } => {
            let result_ = join_async_(base_reader_).await;
            let _ = reply_.send(result_);
        }
        ChannelCommand::Publish {
            post_,
            sender_id_,
            sender_,
            reply_,
        } => {
            let result_ = publish_post_async_(
                writer_,
                base_reader_,
                next_seq_,
                room_id_,
                channel_id_,
                post_,
                sender_id_,
                sender_,
                bump_,
            )
            .await;
            let _ = reply_.send(result_);
        }
    }
}

/// 推进 base reader 到当前 tail 后克隆一个独立 reader。
async fn join_async_(
    base_reader_: &mut ChannelReader,
) -> Result<ChannelSubscription, ImServerError> {
    advance_base_to_tail_async_(base_reader_).await?;
    let reader_ = base_reader_
        .try_clone()
        .map_err(|err_| ImServerError::pebb_read_(err_.to_string()))?;
    Ok(ChannelSubscription::new_(reader_))
}

/// 分配 `seq` 与 Unix 毫秒时间，写入 PEBB，并推进 base reader。
#[allow(clippy::too_many_arguments)]
async fn publish_post_async_(
    writer_: &mut ChannelWriter,
    base_reader_: &mut ChannelReader,
    next_seq_: &mut u64,
    room_id_: u64,
    channel_id_: u64,
    post_: ChannelPost<ServerBump>,
    sender_id_: u64,
    sender_: String,
    bump_: &ServerBump,
) -> Result<ChatMessage<ServerBump>, ImServerError> {
    *next_seq_ = next_seq_.wrapping_add(1);
    let message_ = ChatMessage {
        seq: *next_seq_,
        room_id: room_id_,
        channel_id: channel_id_,
        sender_id: sender_id_,
        sender: abs_str::String::from_str_in(&sender_, bump_.clone()),
        text: abs_str::String::from_str_in(post_.text.as_str(), bump_.clone()),
        timestamp_ms: unix_ms_(),
    };
    write_event_async_(writer_, ChannelEvent::Message(message_.clone())).await?;
    advance_base_to_tail_async_(base_reader_).await?;
    Ok(message_)
}

/// 把 base reader 推进到当前 tail，返回消费掉的事件数量。
async fn advance_base_to_tail_async_(
    base_reader_: &mut ChannelReader,
) -> Result<usize, ImServerError> {
    let mut drained_ = 0usize;
    loop {
        let demand_ = Demand::no_more_than(K_PEBB_BATCH_ITEMS);
        let progressed_ = match base_reader_.try_read(&demand_).into_inner() {
            SomeLR::Left(mut segment_) | SomeLR::Both(mut segment_, _) => {
                drained_ += discard_segment_(&mut segment_);
                true
            }
            SomeLR::Right(PebbConsumerError::Drained) => false,
            SomeLR::Right(PebbConsumerError::Lost { .. }) => true,
            SomeLR::Right(PebbConsumerError::Closing) => return Ok(drained_),
            SomeLR::Right(err_) => return Err(ImServerError::pebb_read_(err_.to_string())),
        };
        if progressed_ {
            continue;
        }
        // 同步路径没有可读的 hot 段：若逻辑上仍有剩余，说明页已进入冷页路径，
        // 用异步读取让 reader 游标前移（Blackhole 会返回 Lost 并跳过旧页）。
        let remaining_ = match base_reader_.consumer_state() {
            Some((remaining_, _closed_)) => remaining_,
            None => 0usize,
        };
        if remaining_ == 0usize {
            return Ok(drained_);
        }
        let demand_ = Demand::no_more_than(K_PEBB_BATCH_ITEMS);
        match base_reader_.read_async(&demand_).await.into_inner() {
            SomeLR::Left(mut segment_) | SomeLR::Both(mut segment_, _) => {
                drained_ += discard_segment_(&mut segment_);
            }
            SomeLR::Right(PebbConsumerError::Lost { .. }) => {}
            SomeLR::Right(PebbConsumerError::Closing) => return Ok(drained_),
            SomeLR::Right(err_) => return Err(ImServerError::pebb_read_(err_.to_string())),
        }
    }
}

/// 把一条 `ChannelEvent` 写入 PEBB（等待写端可写后写入一个元素）。
async fn write_event_async_(
    writer_: &mut ChannelWriter,
    event_: ChannelEvent<ServerBump>,
) -> Result<(), ImServerError> {
    let demand_ = Demand::no_more_than(1usize);
    let mut segment_ = match writer_.write_async(&demand_).await.into_inner() {
        SomeLR::Left(segment_) | SomeLR::Both(segment_, _) => segment_,
        SomeLR::Right(err_) => return Err(ImServerError::pebb_write_(err_.to_string())),
    };
    // `ChannelEvent` 非 `Copy`：用单槽 `MaybeUninit` 源把值 move 进页帧，源槽位搬出后
    // 不再由 `MaybeUninit` 负责析构，drop 责任转交 PEBB 页帧。
    let mut source_ = [MaybeUninit::new(event_)];
    let moved_ = segment_.move_items_from(&source_[..]);
    drop(segment_);
    if moved_ != 1usize {
        // 未搬出的槽位仍持有原始值；这里负责析构，避免错误路径泄漏。
        for slot_ in &mut source_[moved_..] {
            // SAFETY: 前 `moved_` 个槽位已搬出，剩余槽位尚未搬出，仍持有原值。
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
fn take_one_event_(segment_: &mut ChannelSegmRef<'_>) -> Option<ChannelEvent<ServerBump>> {
    let mut slot_ = [MaybeUninit::<ChannelEvent<ServerBump>>::uninit()];
    let moved_ = segment_.move_items_to(&mut slot_[..]);
    if moved_ == 0usize {
        return None;
    }
    // SAFETY: `move_items_to` 已把前 `moved_` 个槽位初始化为合法 `ChannelEvent`；
    // `moved_` 至多 1，因此 `slot_[0]` 一定已初始化，且只读取一次。
    let event_ = unsafe { slot_[0].assume_init_read() };
    Some(event_)
}

/// 消费并析构读段中的所有元素，返回消费数量。
fn discard_segment_(segment_: &mut ChannelSegmRef<'_>) -> usize {
    let mut scratch_: [MaybeUninit<ChannelEvent<ServerBump>>; K_PEBB_BATCH_ITEMS] =
        core::array::from_fn(|_| MaybeUninit::uninit());
    let moved_ = segment_.move_items_to(&mut scratch_[..]);
    for slot_ in &mut scratch_[..moved_] {
        // SAFETY: `move_items_to` 已把前 `moved_` 个槽位初始化为合法 `ChannelEvent`。
        unsafe {
            slot_.assume_init_drop();
        }
    }
    moved_
}

/// 从频道 reader 读取下一条事件。
///
/// 返回值：
/// - `Ok(Some(event))`：读到一条事件（消息或 Ping）；
/// - `Ok(None)`：写端已关闭或读取被取消，Pull 流应正常结束；
/// - `Err(err)`：PEBB 读错误（`Lost` 会跳过旧页后继续，不返回错误）。
///
/// 读取等待经 `may_cancel_with` 附带请求级取消令牌；future 被提前 drop 时 PEBB 的
/// 等待节点会被清理，不会泄漏。
pub(crate) async fn next_event_async<K>(
    reader_: &mut ChannelReader,
    cancel_: K,
) -> Result<Option<ChannelEvent<ServerBump>>, ImServerError>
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
                // 理论上异步读不应立刻 Drained；短暂让出运行时避免忙等。
                let runtime_ = abs_art_facade::default_rt_();
                abs_art_facade::TrDelay::delay(&runtime_, Duration::from_millis(1u64)).await;
                continue;
            }
            SomeLR::Right(err_) => return Err(ImServerError::pebb_read_(err_.to_string())),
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
