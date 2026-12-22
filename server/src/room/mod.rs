//! 房间广播：PEBB 房间 actor、命令与订阅句柄。
//!
//! 本模块只做导出层级；具体逻辑在 [`actor`]（PEBB 读写与 actor 循环）与 [`hub`]
//! （应用级命令句柄）中。
//!
//! # `room`: room broadcast over PEBB
//!
//! This module only re-exports; the PEBB actor lives in `actor` and the application-level
//! command handle lives in `hub`.

mod actor;
mod hub;

pub(crate) use actor::{RoomActor, RoomCommand, RoomReader, RoomSubscription, next_event_async};
pub(crate) use hub::ChatHub;
