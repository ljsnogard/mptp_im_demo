//! 服务端共享状态：数据库句柄、目录缓存、会话缓存与频道句柄表。
//!
//! 这些状态在连接之间共享，放进 `mptp_serving` 的 `AppServices`；controller 也持有同一
//! 份克隆。所有字段都是可克隆的共享句柄。
//!
//! # `state`: shared server state
//!
//! Database handle, directory cache, session cache and channel handle table shared across
//! connections through `AppServices`.

use crate::auth::SessionCache;
use crate::channel::ChannelHub;
use crate::db::DbHandle;
use crate::directory::Directory;

/// 服务端共享状态。
#[derive(Clone)]
pub(crate) struct AppState {
    /// 房间/频道/用户/成员关系的读侧缓存。
    pub(crate) directory_: std::sync::Arc<std::sync::RwLock<Directory>>,

    /// 会话 token 哈希缓存。
    pub(crate) sessions_: std::sync::Arc<std::sync::RwLock<SessionCache>>,

    /// 数据库 actor 命令句柄。
    pub(crate) db_: DbHandle,

    /// 每个文字频道的 PEBB actor 句柄表。
    pub(crate) channels_: ChannelHub,
}
