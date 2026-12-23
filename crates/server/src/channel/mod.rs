//! 文字频道广播：每频道一个 `pebb_mq` actor 与频道句柄表。
//!
//! 本模块只做导出层级；具体实现分在 [`actor`]（PEBB 读写与频道 actor 循环）与 [`hub`]
//! （按需创建频道 actor 的应用级句柄）中。
//!
//! # `channel`: per-text-channel broadcast over PEBB
//!
//! This module only re-exports; the PEBB actor lives in `actor` and the lazily created
//! per-channel handle table lives in `hub`.

mod actor;
mod hub;

pub(crate) use actor::{
    ChannelActor, ChannelCommand, ChannelCommandSender, ChannelSubscription, next_event_async,
};
pub(crate) use hub::ChannelHub;
