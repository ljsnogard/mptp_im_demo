//! 房间与频道资源 controller：`im/v1/rooms...`。
//!
//! 端点：
//!
//! - `View im/v1/rooms` / `View im/v1/rooms/{room_id}`：列房间与读取房间摘要；
//! - `Post im/v1/rooms`：创建房间（自动加入创建者并生成默认文字/语音频道）；
//! - `Post im/v1/rooms/join`：加入房间；
//! - `Drop im/v1/rooms/{room_id}/members/me`：离开房间；
//! - `View im/v1/rooms/{room_id}/channels`：列频道；
//! - `Post im/v1/rooms/{room_id}/channels`：创建文字或语音频道（仅房间成员）。
//!
//! 写操作都经数据库 actor，成功后再由 actor 更新内存目录；读操作直接读目录缓存。
//!
//! # `rooms`: room and channel resource controller

use core::alloc::AllocatorClone;

use im_protocol::{
    ChannelInfo, ChannelList, CreateChannel, CreateRoom, JoinRoom, K_MAX_CHANNEL_NAME_BYTES,
    K_MAX_ROOM_NAME_BYTES, RoomInfo, RoomList, validate_space_name,
};
use mptp_serving::{AuthIdentity, x_deps::bumplist_alloc::TrBumpListAlloc};
use rpc_svc_macro::rpc;

use super::{ApiError, TypeCheckMiddleware_, dto};
use crate::{auth::user_id_from_identity_, state::AppState};

/// 房间与频道 controller：`B` 是服务端请求 arena 类型。
pub(crate) struct RoomsController<B: TrBumpListAlloc + AllocatorClone> {
    /// 共享状态。
    state_: AppState,

    /// 构造响应 DTO 时使用的 arena 句柄。
    bump_: B,
}

impl<B: TrBumpListAlloc + AllocatorClone> RoomsController<B> {
    /// 用共享状态与 arena 构造 controller。
    pub(crate) fn new_(state_: AppState, bump_: B) -> Self {
        RoomsController { state_, bump_ }
    }

    /// 从认证身份解析用户标识。
    fn caller_id_(&self, caller_: &AuthIdentity) -> Result<u64, ApiError> {
        user_id_from_identity_(caller_)
            .ok_or_else(|| ApiError::Unauthorized("认证主体非法".to_string()))
    }
}

#[rpc(controller = "im/v1/rooms", middleware = TypeCheckMiddleware_)]
impl<B: TrBumpListAlloc + AllocatorClone> RoomsController<B> {
    /// `View im/v1/rooms`：列出全部房间及其频道。
    #[rpc(view = ".")]
    async fn list_rooms(
        &self,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<RoomList<B>, ApiError> {
        let user_id_ = self.caller_id_(&caller)?;
        let directory_ = self
            .state_
            .directory_
            .read()
            .unwrap_or_else(|poisoned_| poisoned_.into_inner());
        Ok(RoomList {
            rooms: directory_.rooms_for_(user_id_, self.bump_.clone()),
        })
    }

    /// `Post im/v1/rooms`：创建房间并自动生成默认文字/语音频道。
    #[rpc(post = ".")]
    async fn create_room(
        &self,
        #[rpc(from = "body")] body: CreateRoom<B>,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<RoomInfo<B>, ApiError> {
        let user_id_ = self.caller_id_(&caller)?;
        let name_ = body.name.as_str().trim().to_string();
        validate_space_name(&name_, K_MAX_ROOM_NAME_BYTES)
            .map_err(|message_| ApiError::BadRequest(message_.to_string()))?;
        let room_ = self
            .state_
            .db_
            .create_room_(name_, user_id_)
            .await
            .map_err(ApiError::from)?;
        Ok(dto::room_info_in_(&room_, self.bump_.clone()))
    }

    /// `View im/v1/rooms/{room_id}`：读取一个房间的摘要。
    #[rpc(view = "{room_id}")]
    async fn get_room(
        &self,
        room_id: u64,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<RoomInfo<B>, ApiError> {
        let user_id_ = self.caller_id_(&caller)?;
        let directory_ = self
            .state_
            .directory_
            .read()
            .unwrap_or_else(|poisoned_| poisoned_.into_inner());
        directory_
            .room_info_(room_id, user_id_, self.bump_.clone())
            .ok_or_else(|| ApiError::NotFound(format!("未知房间：{room_id}")))
    }

    /// `Post im/v1/rooms/join`：加入指定房间。
    #[rpc(post = "join")]
    async fn join_room(
        &self,
        #[rpc(from = "body")] body: JoinRoom<B>,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<RoomInfo<B>, ApiError> {
        let user_id_ = self.caller_id_(&caller)?;
        let room_ = self
            .state_
            .db_
            .join_room_(user_id_, body.room_id)
            .await
            .map_err(ApiError::from)?;
        Ok(dto::room_info_in_(&room_, self.bump_.clone()))
    }

    /// `Drop im/v1/rooms/{room_id}/members/me`：离开房间。
    #[rpc(drop = "{room_id}/members/me")]
    async fn leave_room(
        &self,
        room_id: u64,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<(), ApiError> {
        let user_id_ = self.caller_id_(&caller)?;
        self.state_
            .db_
            .leave_room_(user_id_, room_id)
            .await
            .map_err(ApiError::from)
    }

    /// `View im/v1/rooms/{room_id}/channels`：列出一个房间的频道。
    #[rpc(view = "{room_id}/channels")]
    async fn list_channels(
        &self,
        room_id: u64,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<ChannelList<B>, ApiError> {
        let _user_id_ = self.caller_id_(&caller)?;
        let directory_ = self
            .state_
            .directory_
            .read()
            .unwrap_or_else(|poisoned_| poisoned_.into_inner());
        if !directory_.has_room_(room_id) {
            return Err(ApiError::NotFound(format!("未知房间：{room_id}")));
        }
        Ok(ChannelList {
            channels: directory_.channels_for_(room_id, self.bump_.clone()),
        })
    }

    /// `Post im/v1/rooms/{room_id}/channels`：在已加入的房间内创建频道。
    #[rpc(post = "{room_id}/channels")]
    async fn create_channel(
        &self,
        room_id: u64,
        #[rpc(from = "body")] body: CreateChannel<B>,
        #[rpc(from = "parts")] caller: AuthIdentity,
    ) -> Result<ChannelInfo<B>, ApiError> {
        let user_id_ = self.caller_id_(&caller)?;
        let (room_exists_, is_member_) = {
            let directory_ = self
                .state_
                .directory_
                .read()
                .unwrap_or_else(|poisoned_| poisoned_.into_inner());
            (
                directory_.has_room_(room_id),
                directory_.is_member_(room_id, user_id_),
            )
        };
        if !room_exists_ {
            return Err(ApiError::NotFound(format!("未知房间：{room_id}")));
        }
        if !is_member_ {
            return Err(ApiError::Forbidden("尚未加入该房间".to_string()));
        }
        let name_ = body.name.as_str().trim().to_string();
        validate_space_name(&name_, K_MAX_CHANNEL_NAME_BYTES)
            .map_err(|message_| ApiError::BadRequest(message_.to_string()))?;
        let channel_ = self
            .state_
            .db_
            .create_channel_(room_id, name_, body.kind)
            .await
            .map_err(ApiError::from)?;
        Ok(dto::channel_info_in_(&channel_, self.bump_.clone()))
    }
}
