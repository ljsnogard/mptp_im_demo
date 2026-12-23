//! 服务端 DTO 的 arena 转换辅助。
//!
//! DB actor 持有应用级的 `ServerBump`，因此它的 DTO 回包分配在那个长期 arena 上；具体
//! controller / service 可能被泛型化为任意 `B: TrBumpListAlloc`（实际装配时也是服务器
//! 的 B）。这里把 DB 回包里的字段复制进调用者传入的 `B`，让响应 DTO 落在调用者的 arena
//! 上，不把 DB 的 arena 句柄泄漏到 wire 路径。
//!
//! # `dto`: allocator conversion helpers for server DTOs

use core::alloc::AllocatorClone;

use im_protocol::{ChannelInfo, RoomInfo, UserInfo};
use mptp_serving::x_deps::bumplist_alloc::TrBumpListAlloc;

use crate::ServerBump;

/// 把 `ServerBump` 上的用户信息复制到调用者 arena。
pub(super) fn user_info_in_<B: TrBumpListAlloc + AllocatorClone>(
    value_: &UserInfo<ServerBump>,
    alloc_: B,
) -> UserInfo<B> {
    UserInfo {
        id: value_.id,
        username: abs_str::String::from_str_in(value_.username.as_str(), alloc_),
    }
}

/// 把 `ServerBump` 上的频道信息复制到调用者 arena。
pub(super) fn channel_info_in_<B: TrBumpListAlloc + AllocatorClone>(
    value_: &ChannelInfo<ServerBump>,
    alloc_: B,
) -> ChannelInfo<B> {
    ChannelInfo {
        id: value_.id,
        room_id: value_.room_id,
        name: abs_str::String::from_str_in(value_.name.as_str(), alloc_),
        kind: value_.kind,
    }
}

/// 把 `ServerBump` 上的房间信息（含频道列表）复制到调用者 arena。
pub(super) fn room_info_in_<B: TrBumpListAlloc + AllocatorClone>(
    value_: &RoomInfo<ServerBump>,
    alloc_: B,
) -> RoomInfo<B> {
    let mut channels_ = Vec::new_in(alloc_.clone());
    for channel_ in &value_.channels {
        channels_.push(channel_info_in_(channel_, alloc_.clone()));
    }
    RoomInfo {
        id: value_.id,
        name: abs_str::String::from_str_in(value_.name.as_str(), alloc_.clone()),
        owner_id: value_.owner_id,
        joined: value_.joined,
        channels: channels_,
    }
}
