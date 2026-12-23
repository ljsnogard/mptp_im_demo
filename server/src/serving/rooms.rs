//! 房间资源的 unary controller：View / Post / Drop / Head 与多来源参数绑定。
//!
//! 这个 controller 是 Tier 1 宏能力的服务端验收面：
//!
//! - `View im/v1/rooms` 与 `View im/v1/rooms/{room_id}` 验证无 body 与 path 参数；
//! - `Post im/v1/rooms` 验证请求体绑定与错误状态映射；
//! - `Drop im/v1/rooms/{room_id}` 验证 path 参数与无体回复；
//! - `Head im/v1/rooms/{room_id}` 验证 path + header 参数、显式 Head 无体回复；
//! - `middleware = TypeCheckMiddleware_` 验证 controller 安装时自动装配共享中间件。
//!
//! 当前 demo 只维护默认房间 `general`（id = 1）；创建其它房间与删除默认房间会返回明确
//! 业务错误，而不是伪造成功。消息广播仍由 `RoomEventsController` 的 Pull 流承担。
//!
//! # `rooms`: unary controller for the room resource
//!
//! The controller exercises the Tier 1 macro: path/header/body binding, explicit `Head`/
//! `Drop` no-body replies, error mapping and controller-installed middleware. Only the
//! default room exists, so unsupported mutations return explicit business errors.

use im_protocol::{K_DEFAULT_ROOM, RoomInfo, RoomList};
use rpc_core_v1::{serving::TrReplyError, x_deps::abs_mptp::spec::Status};
use rpc_svc_macro::rpc;

use super::TypeCheckMiddleware_;

/// 房间资源 controller。
pub(crate) struct RoomsController;

impl RoomsController {
    /// 构造一个房间 controller（当前无连接级状态）。
    pub(crate) fn new_() -> Self {
        RoomsController
    }
}

/// 房间端点的业务错误。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RoomError {
    /// 资源不存在（404）。
    NotFound(String),

    /// 请求与当前状态冲突（409）。
    Conflict(String),

    /// 请求输入非法（400）。
    BadRequest(String),

    /// 当前 demo 明确不支持的写操作（501）。
    Unsupported(String),
}

impl TrReplyError for RoomError {
    fn status(&self) -> Status {
        match self {
            RoomError::NotFound(_) => Status::NotFound,
            RoomError::Conflict(_) => Status::new(409u16),
            RoomError::BadRequest(_) => Status::BadRequest,
            RoomError::Unsupported(_) => Status::NotImplemented,
        }
    }

    fn message(&self) -> String {
        match self {
            RoomError::NotFound(message)
            | RoomError::Conflict(message)
            | RoomError::BadRequest(message)
            | RoomError::Unsupported(message) => message.clone(),
        }
    }
}

/// 默认房间的摘要。
fn default_room_info_() -> RoomInfo {
    RoomInfo {
        id: 1u64,
        name: K_DEFAULT_ROOM.to_string(),
        message_count: 0u64,
    }
}

/// 房间 controller：共享中间件由 `middleware = TypeCheckMiddleware_` 声明。
#[rpc(interface = "im/v1", middleware = TypeCheckMiddleware_)]
impl RoomsController {
    /// `View im/v1/rooms`：列出当前可见房间。
    #[rpc(view = "rooms")]
    async fn list_rooms(&self) -> Result<RoomList, RoomError> {
        Ok(RoomList {
            rooms: vec![default_room_info_()],
        })
    }

    /// `View im/v1/rooms/{room_id}`：按 path 参数查询房间摘要。
    #[rpc(view = "rooms/{room_id}")]
    async fn get_room(&self, room_id: u64) -> Result<RoomInfo, RoomError> {
        if room_id == 1u64 {
            Ok(default_room_info_())
        } else {
            Err(RoomError::NotFound(format!("未知房间：{room_id}")))
        }
    }

    /// `Post im/v1/rooms/new/{name}`：path 参数创建房间；当前 demo 只支持默认房间。
    ///
    /// 这里不在协议端定义 `CreateRoom` 之类的请求 DTO：客户端用路径参数就能完整表达
    /// 这个请求，宏直接把 path 绑定到方法参数。
    #[rpc(post = "rooms/new/{name}")]
    async fn create_room(&self, name: String) -> Result<RoomInfo, RoomError> {
        if name == K_DEFAULT_ROOM {
            Err(RoomError::Conflict("默认房间已存在".to_string()))
        } else {
            Err(RoomError::Unsupported(format!(
                "当前 demo 只支持默认房间 `{K_DEFAULT_ROOM}`"
            )))
        }
    }

    /// `Drop im/v1/rooms/{room_id}`：删除房间；默认房间与未知房间都拒绝。
    #[rpc(drop = "rooms/{room_id}")]
    async fn delete_room(&self, room_id: u64) -> Result<(), RoomError> {
        if room_id == 1u64 {
            Err(RoomError::Conflict("不能删除默认房间".to_string()))
        } else {
            Err(RoomError::NotFound(format!("未知房间：{room_id}")))
        }
    }

    /// `Head im/v1/rooms/{room_id}`：显式 Head；header 参数必须是 `ok`。
    #[rpc(head = "rooms/{room_id}")]
    async fn head_room(
        &self,
        room_id: u64,
        #[rpc(param = "x-room-probe", from = "header")] probe: String,
    ) -> Result<(), RoomError> {
        if probe != "ok" {
            return Err(RoomError::BadRequest("x-room-probe 必须为 ok".to_string()));
        }
        if room_id == 1u64 {
            Ok(())
        } else {
            Err(RoomError::NotFound(format!("未知房间：{room_id}")))
        }
    }
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试房间错误映射到稳定的响应状态与消息。
    /// Test that room errors map to stable response statuses and messages.
    ///
    /// - 手段：分别构造四类 `RoomError`，读取 `TrReplyError::status` 与 `message`。
    /// - 判断：状态分别为 404 / 409 / 400 / 501，消息保留原文。
    ///
    /// - Means: build each `RoomError` variant and read `TrReplyError::status`/`message`.
    /// - Verdict: statuses are 404/409/400/501 and messages stay intact.
    #[test]
    fn room_error_mapping_() {
        let not_found = RoomError::NotFound("missing".to_string());
        assert_eq!(TrReplyError::status(&not_found), Status::NotFound);
        assert_eq!(TrReplyError::message(&not_found), "missing");

        let conflict = RoomError::Conflict("conflict".to_string());
        assert_eq!(TrReplyError::status(&conflict), Status::new(409u16));
        assert_eq!(TrReplyError::message(&conflict), "conflict");

        let bad = RoomError::BadRequest("bad".to_string());
        assert_eq!(TrReplyError::status(&bad), Status::BadRequest);

        let unsupported = RoomError::Unsupported("unsupported".to_string());
        assert_eq!(TrReplyError::status(&unsupported), Status::NotImplemented);
    }
}
