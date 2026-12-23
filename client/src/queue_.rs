//! 客户端内部 `mpmc-chan` 队列的类型别名与构造器。
//!
//! 所有队列都是有界 MPMC；buffer 由通道自己拥有（`MpmcBuf`），因此句柄类型可以是
//! `'static`，能跨 UI 线程与后台 compio 线程移动。
//!
//! # `queue_`: typed `mpmc-chan` aliases and constructors

use mpmc_chan::{DefaultConfig, MpmcBuf, MpmcChan, Receiver, Sender};

use crate::event_::ClientEvent;
use crate::worker_::Command;

/// UI → 后台线程命令队列容量（2 的幂）。
pub(crate) const K_COMMAND_CAP: usize = 256usize;

/// 后台线程 → UI 事件队列容量（2 的幂）。
pub(crate) const K_EVENT_CAP: usize = 1024usize;

/// 后台线程 → 频道 Push 任务的待发送文本队列容量（2 的幂）。
pub(crate) const K_OUTBOUND_CAP: usize = 64usize;

/// UI → 后台线程命令发送端。
pub(crate) type CommandSender =
    Sender<'static, Command, K_COMMAND_CAP, MpmcBuf<Command, K_COMMAND_CAP>, DefaultConfig>;

/// UI → 后台线程命令接收端。
pub(crate) type CommandReceiver =
    Receiver<'static, Command, K_COMMAND_CAP, MpmcBuf<Command, K_COMMAND_CAP>, DefaultConfig>;

/// 后台线程 → UI 事件发送端。
pub(crate) type EventSender =
    Sender<'static, ClientEvent, K_EVENT_CAP, MpmcBuf<ClientEvent, K_EVENT_CAP>, DefaultConfig>;

/// 后台线程 → UI 事件接收端；由 [`crate::ChatEvents`] 交给 UI 任务。
pub type EventReceiver =
    Receiver<'static, ClientEvent, K_EVENT_CAP, MpmcBuf<ClientEvent, K_EVENT_CAP>, DefaultConfig>;

/// 频道待发送文本发送端。
pub(crate) type OutboundSender =
    Sender<'static, String, K_OUTBOUND_CAP, MpmcBuf<String, K_OUTBOUND_CAP>, DefaultConfig>;

/// 频道待发送文本接收端。
pub(crate) type OutboundReceiver =
    Receiver<'static, String, K_OUTBOUND_CAP, MpmcBuf<String, K_OUTBOUND_CAP>, DefaultConfig>;

/// 创建 UI 命令队列。
pub(crate) fn command_channel_() -> (CommandSender, CommandReceiver) {
    let buffer_: MpmcBuf<Command, K_COMMAND_CAP> = MpmcBuf::new();
    MpmcChan::<Command, K_COMMAND_CAP, MpmcBuf<Command, K_COMMAND_CAP>, DefaultConfig>::new(
        buffer_,
    )
}

/// 创建 UI 事件队列。
pub(crate) fn event_channel_() -> (EventSender, EventReceiver) {
    let buffer_: MpmcBuf<ClientEvent, K_EVENT_CAP> = MpmcBuf::new();
    MpmcChan::<
        ClientEvent,
        K_EVENT_CAP,
        MpmcBuf<ClientEvent, K_EVENT_CAP>,
        DefaultConfig,
    >::new(buffer_)
}

/// 创建当前频道的待发送文本队列。
pub(crate) fn outbound_channel_() -> (OutboundSender, OutboundReceiver) {
    let buffer_: MpmcBuf<String, K_OUTBOUND_CAP> = MpmcBuf::new();
    MpmcChan::<String, K_OUTBOUND_CAP, MpmcBuf<String, K_OUTBOUND_CAP>, DefaultConfig>::new(
        buffer_,
    )
}
