//! 内存目录：房间、频道、成员关系与用户名的读侧缓存。
//!
//! 权威数据存放在 Turso；服务端启动时加载、写操作成功后由数据库 actor 同步更新本缓存。
//! 请求路径（列房间、权限检查、消息发送者用户名）只读本缓存，不访问数据库。缓存由
//! `std::sync::RwLock` 保护；临界区都是短小的同步操作，不跨 `await` 持锁。
//!
//! # `directory`: in-memory read cache of rooms, channels, memberships and usernames
//!
//! Turso is the source of truth. The cache is loaded at startup and updated by the
//! database actor after each successful write; hot request paths only read this cache.

use core::alloc::AllocatorClone;
use std::{
    collections::{HashMap, HashSet},
    sync::RwLock,
};

use im_protocol::{ChannelInfo, ChannelKind, RoomInfo, UserInfo};
use mptp_serving::x_deps::bumplist_alloc::TrBumpListAlloc;

/// 一个用户的缓存记录。
#[derive(Clone, Debug)]
struct UserRecord_ {
    /// 用户名。
    username_: String,
}

/// 一个房间的缓存记录。
#[derive(Clone, Debug)]
struct RoomRecord_ {
    /// 房间名。
    name_: String,

    /// 创建者用户标识。
    owner_id_: u64,
}

/// 一个频道的缓存记录。
#[derive(Clone, Debug)]
struct ChannelRecord_ {
    /// 所属房间。
    room_id_: u64,

    /// 频道名。
    name_: String,

    /// 频道种类。
    kind_: ChannelKind,
}

/// 内存目录：房间、频道、成员关系与用户。
#[derive(Clone, Debug, Default)]
pub(crate) struct Directory {
    /// 用户标识 → 用户名。
    users_: HashMap<u64, UserRecord_>,

    /// 房间标识 → 房间记录。
    rooms_: HashMap<u64, RoomRecord_>,

    /// 频道标识 → 频道记录。
    channels_: HashMap<u64, ChannelRecord_>,

    /// 房间标识 → 有序频道标识列表。
    room_channels_: HashMap<u64, Vec<u64>>,

    /// 房间标识 → 成员用户标识集合。
    members_: HashMap<u64, HashSet<u64>>,
}

impl Directory {
    /// 构造空目录。
    pub(crate) fn new_() -> Self {
        Directory::default()
    }

    /// 记录一个新注册的用户。
    pub(crate) fn insert_user_(&mut self, user_id_: u64, username_: String) {
        self.users_.insert(user_id_, UserRecord_ { username_ });
    }

    /// 查询用户名。
    pub(crate) fn username_(&self, user_id_: u64) -> Option<&str> {
        self.users_
            .get(&user_id_)
            .map(|record_| record_.username_.as_str())
    }

    /// 把用户信息转成协议 DTO，并把用户名字符串分配进调用者传入的 arena。
    pub(crate) fn user_info_<B: TrBumpListAlloc + AllocatorClone>(
        &self,
        user_id_: u64,
        alloc_: B,
    ) -> Option<UserInfo<B>> {
        let record_ = self.users_.get(&user_id_)?;
        Some(UserInfo {
            id: user_id_,
            username: abs_str::String::from_str_in(&record_.username_, alloc_),
        })
    }

    /// 记录一个新房间（不创建频道）。
    pub(crate) fn insert_room_(&mut self, room_id_: u64, name_: String, owner_id_: u64) {
        self.rooms_
            .insert(room_id_, RoomRecord_ { name_, owner_id_ });
    }

    /// 房间是否存在。
    pub(crate) fn has_room_(&self, room_id_: u64) -> bool {
        self.rooms_.contains_key(&room_id_)
    }

    /// 记录一个新频道。
    pub(crate) fn insert_channel_(
        &mut self,
        channel_id_: u64,
        room_id_: u64,
        name_: String,
        kind_: ChannelKind,
    ) {
        self.channels_.insert(
            channel_id_,
            ChannelRecord_ {
                room_id_,
                name_: name_.clone(),
                kind_,
            },
        );
        self.room_channels_
            .entry(room_id_)
            .or_default()
            .push(channel_id_);
    }

    /// 同一房间内频道名是否已存在。
    pub(crate) fn channel_name_exists_(&self, room_id_: u64, name_: &str) -> bool {
        self.channels_
            .values()
            .any(|record_| record_.room_id_ == room_id_ && record_.name_ == name_)
    }

    /// 查询频道信息，并把频道名分配进调用者传入的 arena。
    pub(crate) fn channel_<B: TrBumpListAlloc + AllocatorClone>(
        &self,
        channel_id_: u64,
        alloc_: B,
    ) -> Option<ChannelInfo<B>> {
        let record_ = self.channels_.get(&channel_id_)?;
        Some(ChannelInfo {
            id: channel_id_,
            room_id: record_.room_id_,
            name: abs_str::String::from_str_in(&record_.name_, alloc_),
            kind: record_.kind_,
        })
    }

    /// 某房间的频道列表（创建顺序）；列表与频道名字符串都从 `alloc_` 分配。
    pub(crate) fn channels_for_<B: TrBumpListAlloc + AllocatorClone>(
        &self,
        room_id_: u64,
        alloc_: B,
    ) -> Vec<ChannelInfo<B>, B> {
        let mut out_ = Vec::new_in(alloc_.clone());
        if let Some(ids_) = self.room_channels_.get(&room_id_) {
            for channel_id_ in ids_ {
                if let Some(channel_) = self.channel_(*channel_id_, alloc_.clone()) {
                    out_.push(channel_);
                }
            }
        }
        out_
    }

    /// 加入房间的成员关系是否已存在。
    pub(crate) fn add_member_(&mut self, room_id_: u64, user_id_: u64) {
        self.members_.entry(room_id_).or_default().insert(user_id_);
    }

    /// 删除成员关系。
    pub(crate) fn remove_member_(&mut self, room_id_: u64, user_id_: u64) {
        if let Some(members_) = self.members_.get_mut(&room_id_) {
            members_.remove(&user_id_);
        }
    }

    /// 用户是否已加入房间。
    pub(crate) fn is_member_(&self, room_id_: u64, user_id_: u64) -> bool {
        self.members_
            .get(&room_id_)
            .is_some_and(|members_| members_.contains(&user_id_))
    }

    /// 构造以 `viewer_id_` 为视角的房间摘要，字符串 / 频道列表分配进 `alloc_`。
    pub(crate) fn room_info_<B: TrBumpListAlloc + AllocatorClone>(
        &self,
        room_id_: u64,
        viewer_id_: u64,
        alloc_: B,
    ) -> Option<RoomInfo<B>> {
        let record_ = self.rooms_.get(&room_id_)?;
        Some(RoomInfo {
            id: room_id_,
            name: abs_str::String::from_str_in(&record_.name_, alloc_.clone()),
            owner_id: record_.owner_id_,
            joined: self.is_member_(room_id_, viewer_id_),
            channels: self.channels_for_(room_id_, alloc_),
        })
    }

    /// 列出全部房间（按标识升序），带调用者视角的 `joined` 与频道。
    pub(crate) fn rooms_for_<B: TrBumpListAlloc + AllocatorClone>(
        &self,
        viewer_id_: u64,
        alloc_: B,
    ) -> Vec<RoomInfo<B>, B> {
        let mut ids_: Vec<u64> = self.rooms_.keys().copied().collect();
        ids_.sort_unstable();
        let mut out_ = Vec::new_in(alloc_.clone());
        for room_id_ in ids_ {
            if let Some(room_) = self.room_info_(room_id_, viewer_id_, alloc_.clone()) {
                out_.push(room_);
            }
        }
        out_
    }

    /// 指定房间、指定频道是否是一个存在的文字频道。
    pub(crate) fn is_text_channel_in_room_(&self, room_id_: u64, channel_id_: u64) -> bool {
        self.channels_.get(&channel_id_).is_some_and(|record_| {
            record_.room_id_ == room_id_ && record_.kind_ == ChannelKind::Text
        })
    }
}

/// 服务端共享的目录句柄。
pub(crate) type DirectoryHandle = std::sync::Arc<RwLock<Directory>>;

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试房间/频道/成员关系的读写与视角转换。
    /// Test room/channel/membership reads and per-viewer room info.
    ///
    /// - 手段：构造目录并插入用户、房间、频道与成员关系，再读取列表与视图。
    /// - 判断：加入者看到 `joined=true` 并带频道列表，未加入者看到 `joined=false`；
    ///   文字频道归属检查正确。
    ///
    /// - Means: populate the directory and read lists and room info for two viewers.
    /// - Verdict: the member sees `joined=true` with channels, the non-member does not, and
    ///   the text-channel membership check is accurate.
    #[test]
    fn room_and_channel_views_() {
        let bump_ = crate::serving::types::request_bump_().expect("测试 bump 初始化");
        let mut directory_ = Directory::new_();
        directory_.insert_user_(1u64, "alice".to_string());
        directory_.insert_room_(10u64, "rust".to_string(), 1u64);
        directory_.insert_channel_(100u64, 10u64, "general".to_string(), ChannelKind::Text);
        directory_.insert_channel_(101u64, 10u64, "General".to_string(), ChannelKind::Voice);
        directory_.add_member_(10u64, 1u64);

        let member_view_ = directory_
            .room_info_(10u64, 1u64, bump_.clone())
            .expect("房间应存在");
        assert!(member_view_.joined);
        assert_eq!(member_view_.channels.len(), 2usize);
        assert_eq!(member_view_.channels[0].id, 100u64);

        let other_view_ = directory_
            .room_info_(10u64, 2u64, bump_.clone())
            .expect("房间应存在");
        assert!(!other_view_.joined);

        assert!(directory_.is_text_channel_in_room_(10u64, 100u64));
        assert!(!directory_.is_text_channel_in_room_(10u64, 101u64));
        assert!(!directory_.is_text_channel_in_room_(11u64, 100u64));
        assert_eq!(directory_.username_(1u64), Some("alice"));
        assert!(directory_.channel_name_exists_(10u64, "general"));
        assert!(!directory_.channel_name_exists_(10u64, "random"));
    }
}
