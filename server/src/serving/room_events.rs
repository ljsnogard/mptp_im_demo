//! 基于 `#[rpc(controller)]` 的 Pull 端点：订阅默认房间事件流。
//!
//! 路由由 `#[rpc(pull = "general/events")]` 生成，完整模式是
//! `im/v1/rooms/general/events`；宏为它生成 `Endpoint`、typed response 头与
//! `install_into`。业务侧只提供一个异步迭代器：第一次 `next_async` 时向房间 actor
//! 申请从当前 tail 开始的独立 PEBB reader，之后逐条交出 `RoomEvent`。
//!
//! # `room_events`: macro-generated Pull controller
//!
//! The route comes from `#[rpc(pull = "general/events")]`; the macro emits the
//! `Endpoint`, typed response headers and `install_into`. The business side supplies an
//! async iterator that lazily joins the room actor on its first `next_async` and then
//! yields `RoomEvent` items from an independent PEBB reader.

use im_protocol::RoomEvent;
use rpc_core_v1::x_deps::{
    abs_async_iter::TrAsyncIterator, abs_cancel::TrCancellationToken, gen_mcf2,
};
use rpc_svc_macro::rpc;

use crate::error::ImServerError;
use crate::room::{ChatHub, RoomReader, next_event_async};

/// 房间事件流：懒申请 reader，之后逐条读 PEBB。
pub(crate) struct RoomEventStream {
    /// 房间 actor 命令句柄；首次读取时向它申请 reader。
    hub_: ChatHub,

    /// 申请到的独立 PEBB reader；尚未申请时为 `None`。
    reader_: Option<RoomReader>,
}

impl RoomEventStream {
    /// 由房间命令句柄构造一个尚未订阅的流。
    fn new_(hub_: ChatHub) -> Self {
        RoomEventStream {
            hub_,
            reader_: None,
        }
    }
}

/// 取流中下一条事件；第一次调用时申请 reader。
#[allow(clippy::needless_lifetimes)]
#[gen_mcf2::gen_may_cancel_future(RoomEventsNext, pub(crate), new(pub(crate)))]
async fn room_events_next_<'f, K>(
    stream_: &'f mut RoomEventStream,
    cancel_: K,
) -> Result<RoomEvent, ImServerError>
where
    K: TrCancellationToken,
{
    if stream_.reader_.is_none() {
        let subscription_ = stream_.hub_.join_room_().await?;
        stream_.reader_ = Some(subscription_.into_reader());
    }
    let reader_ = stream_
        .reader_
        .as_mut()
        .ok_or_else(ImServerError::room_closed_)?;
    match next_event_async(reader_, cancel_.child_token()).await? {
        Some(event_) => Ok(event_),
        None => Err(ImServerError::room_closed_()),
    }
}

impl TrAsyncIterator for RoomEventStream {
    type Item = RoomEvent;
    type Err = ImServerError;
    type NextAsync<'f>
        = RoomEventsNextAsync<'f, 'f>
    where
        Self: 'f;

    fn next_async(&mut self) -> Self::NextAsync<'_> {
        RoomEventsNextAsync::new(self)
    }
}

/// 房间事件 Pull controller：`im/v1/rooms/general/events`。
pub(crate) struct RoomEventsController {
    /// 房间 actor 命令句柄；克隆它只是克隆命令发送端。
    hub_: ChatHub,
}

impl RoomEventsController {
    /// 用房间命令句柄构造 controller。
    pub(crate) fn new_(hub_: ChatHub) -> Self {
        RoomEventsController { hub_ }
    }
}

#[rpc(controller = "im/v1/rooms")]
impl RoomEventsController {
    /// `Pull im/v1/rooms/general/events`：逐条返回房间事件。
    #[rpc(pull = "general/events")]
    fn events(&self) -> impl TrAsyncIterator<Item = RoomEvent, Err = ImServerError> {
        RoomEventStream::new_(self.hub_.clone())
    }
}
