//! Turso 数据库 actor：用户、会话、房间、频道与成员关系的持久化。
//!
//! 为什么是 actor：Turso 的 `Connection` 由服务端单线程异步运行时（compio）上的一个本地
//! 任务独占，所有 SQL 写操作经 `mpmc_chan` 队列串行进入；任务在写成功后同步更新
//! [`Directory`] 与 [`SessionCache`]，再经 oneshot 回包。请求路径因而只读内存缓存，不
//! 会在消息收发热路径上触碰数据库。
//!
//! 数据库**不保存聊天记录**：PEBB 只在内存里按频道广播。
//!
//! # `db`: the Turso database actor
//!
//! A single local task owns the Turso connection. Every write goes through an
//! `mpmc_chan` command queue; after a successful SQL statement the task updates the
//! in-memory `Directory` and `SessionCache` before replying. Chat history is not stored.

use core::fmt;

use abs_art_facade::{TrJoinHandle, TrLocalScope};
use futures::channel::oneshot;
use im_protocol::{ChannelInfo, ChannelKind, K_DEFAULT_ROOM_NAME, RoomInfo, UserInfo};
use mpmc_chan::{DefaultConfig, MpmcBuf, Receiver, Sender};
use turso::{Connection, Database, Value};

use crate::ServerBump;
use crate::{
    auth::{SessionCache, unix_ms_},
    config::{K_DB_COMMAND_CAP, K_SESSION_TTL_MS},
    directory::{Directory, DirectoryHandle},
    error::ImServerError,
};

/// 预置房间的默认文字频道名。
const K_SEED_TEXT_CHANNEL: &str = "general";

/// 预置房间的默认语音频道名。
const K_SEED_VOICE_CHANNEL: &str = "General";

/// 会话缓存的共享句柄。
pub(crate) type SessionHandle = std::sync::Arc<std::sync::RwLock<SessionCache>>;

/// 数据库命令队列发送端类型。
type DbSender = Sender<
    'static,
    DbCommand,
    K_DB_COMMAND_CAP,
    MpmcBuf<DbCommand, K_DB_COMMAND_CAP>,
    DefaultConfig,
>;

/// 数据库命令队列接收端类型。
type DbReceiver = Receiver<
    'static,
    DbCommand,
    K_DB_COMMAND_CAP,
    MpmcBuf<DbCommand, K_DB_COMMAND_CAP>,
    DefaultConfig,
>;

/// 数据库操作的错误分类。
#[derive(Debug)]
pub(crate) enum DbError {
    /// actor 已关闭或回复通道断开。
    Closed,

    /// 用户名已被占用。
    UsernameTaken,

    /// 房间名已被占用。
    RoomNameTaken,

    /// 同一房间内频道名已被占用。
    ChannelNameTaken,

    /// 房间不存在。
    RoomNotFound,

    /// 底层 Turso 错误。
    Query(String),
}

impl fmt::Display for DbError {
    fn fmt(&self, f_: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DbError::Closed => f_.write_str("数据库 actor 已关闭"),
            DbError::UsernameTaken => f_.write_str("用户名已被占用"),
            DbError::RoomNameTaken => f_.write_str("房间名已被占用"),
            DbError::ChannelNameTaken => f_.write_str("频道名已被占用"),
            DbError::RoomNotFound => f_.write_str("房间不存在"),
            DbError::Query(detail_) => write!(f_, "数据库查询失败：{detail_}"),
        }
    }
}

impl std::error::Error for DbError {}

impl DbError {
    /// 把内部错误转成对外统一的 [`ImServerError`]。
    pub(crate) fn into_im_error_(self) -> ImServerError {
        ImServerError::database_(self.to_string())
    }
}

/// 数据库 actor 的回包类型。
type Reply<T> = oneshot::Sender<Result<T, DbError>>;

/// 登录查询结果。
#[derive(Clone, Debug)]
pub(crate) struct UserAuthRecord {
    /// 用户标识。
    pub(crate) user_id_: u64,

    /// 用户名。
    pub(crate) username_: String,

    /// Argon2id PHC 哈希字符串。
    pub(crate) password_hash_: String,
}

/// 发给数据库 actor 的命令。
pub(crate) enum DbCommand {
    /// 注册用户并创建首个会话。
    Register {
        /// 用户名。
        username_: String,
        /// 密码哈希。
        password_hash_: String,
        /// token 哈希（十六进制）。
        token_hash_: String,
        /// 会话过期时间（Unix 毫秒）。
        expires_at_ms_: u64,
        /// 回包。
        reply_: Reply<UserInfo<ServerBump>>,
    },

    /// 按用户名查询登录凭据。
    LookupUser {
        /// 用户名。
        username_: String,
        /// 回包。
        reply_: Reply<Option<UserAuthRecord>>,
    },

    /// 为已认证用户创建会话。
    CreateSession {
        /// 用户标识。
        user_id_: u64,
        /// token 哈希（十六进制）。
        token_hash_: String,
        /// 会话过期时间（Unix 毫秒）。
        expires_at_ms_: u64,
        /// 回包。
        reply_: Reply<()>,
    },

    /// 撤销某用户的全部会话（登出）。
    RevokeUserSessions {
        /// 用户标识。
        user_id_: u64,
        /// 回包。
        reply_: Reply<()>,
    },

    /// 创建房间：自动加入创建者并创建默认文字/语音频道。
    CreateRoom {
        /// 房间名。
        name_: String,
        /// 创建者。
        owner_id_: u64,
        /// 回包。
        reply_: Reply<RoomInfo<ServerBump>>,
    },

    /// 加入房间。
    JoinRoom {
        /// 用户标识。
        user_id_: u64,
        /// 房间标识。
        room_id_: u64,
        /// 回包。
        reply_: Reply<RoomInfo<ServerBump>>,
    },

    /// 离开房间。
    LeaveRoom {
        /// 用户标识。
        user_id_: u64,
        /// 房间标识。
        room_id_: u64,
        /// 回包。
        reply_: Reply<()>,
    },

    /// 在房间内创建频道。
    CreateChannel {
        /// 房间标识。
        room_id_: u64,
        /// 频道名。
        name_: String,
        /// 频道种类。
        kind_: ChannelKind,
        /// 回包。
        reply_: Reply<ChannelInfo<ServerBump>>,
    },
}

/// 数据库 actor 的命令句柄。
#[derive(Clone)]
pub(crate) struct DbHandle {
    /// 命令队列发送端。
    sender_: DbSender,
}

impl DbHandle {
    /// 发送一条命令并等待回包。
    async fn request_<T>(&self, make_: impl FnOnce(Reply<T>) -> DbCommand) -> Result<T, DbError>
    where
        T: Send + 'static,
    {
        let (reply_, receiver_) = oneshot::channel();
        self.sender_
            .send_async(make_(reply_))
            .await
            .map_err(|_error_| DbError::Closed)?;
        receiver_.await.map_err(|_error_| DbError::Closed)?
    }

    /// 注册用户并创建首个会话，返回用户信息。
    pub(crate) async fn register_(
        &self,
        username_: String,
        password_hash_: String,
        token_hash_: String,
        expires_at_ms_: u64,
    ) -> Result<UserInfo<ServerBump>, DbError> {
        self.request_(|reply_| DbCommand::Register {
            username_,
            password_hash_,
            token_hash_,
            expires_at_ms_,
            reply_,
        })
        .await
    }

    /// 按用户名查询登录凭据。
    pub(crate) async fn lookup_user_(
        &self,
        username_: String,
    ) -> Result<Option<UserAuthRecord>, DbError> {
        self.request_(|reply_| DbCommand::LookupUser { username_, reply_ })
            .await
    }

    /// 创建会话。
    pub(crate) async fn create_session_(
        &self,
        user_id_: u64,
        token_hash_: String,
        expires_at_ms_: u64,
    ) -> Result<(), DbError> {
        self.request_(|reply_| DbCommand::CreateSession {
            user_id_,
            token_hash_,
            expires_at_ms_,
            reply_,
        })
        .await
    }

    /// 撤销某用户的全部会话。
    pub(crate) async fn revoke_user_sessions_(&self, user_id_: u64) -> Result<(), DbError> {
        self.request_(|reply_| DbCommand::RevokeUserSessions { user_id_, reply_ })
            .await
    }

    /// 创建房间。
    pub(crate) async fn create_room_(
        &self,
        name_: String,
        owner_id_: u64,
    ) -> Result<RoomInfo<ServerBump>, DbError> {
        self.request_(|reply_| DbCommand::CreateRoom {
            name_,
            owner_id_,
            reply_,
        })
        .await
    }

    /// 加入房间。
    pub(crate) async fn join_room_(
        &self,
        user_id_: u64,
        room_id_: u64,
    ) -> Result<RoomInfo<ServerBump>, DbError> {
        self.request_(|reply_| DbCommand::JoinRoom {
            user_id_,
            room_id_,
            reply_,
        })
        .await
    }

    /// 离开房间。
    pub(crate) async fn leave_room_(&self, user_id_: u64, room_id_: u64) -> Result<(), DbError> {
        self.request_(|reply_| DbCommand::LeaveRoom {
            user_id_,
            room_id_,
            reply_,
        })
        .await
    }

    /// 在房间内创建频道。
    pub(crate) async fn create_channel_(
        &self,
        room_id_: u64,
        name_: String,
        kind_: ChannelKind,
    ) -> Result<ChannelInfo<ServerBump>, DbError> {
        self.request_(|reply_| DbCommand::CreateChannel {
            room_id_,
            name_,
            kind_,
            reply_,
        })
        .await
    }
}

/// 打开数据库后的初始化产物。
pub(crate) struct DbInit {
    /// actor 命令句柄。
    pub(crate) handle_: DbHandle,

    /// 已从数据库加载的房间/频道/用户/成员关系缓存。
    pub(crate) directory_: DirectoryHandle,

    /// 已从数据库加载的有效会话缓存。
    pub(crate) sessions_: SessionHandle,
}

/// 数据库 actor：独占 Turso 连接并同步更新内存缓存。
struct DbActor {
    /// 打开数据库时返回的句柄，保持其存活。
    _database_: Database,

    /// 独占的连接。
    connection_: Connection,

    /// 命令接收端。
    commands_: DbReceiver,

    /// 房间/频道/用户/成员关系缓存。
    directory_: DirectoryHandle,

    /// 会话缓存。
    sessions_: SessionHandle,

    /// 数据库 actor 构造 DTO 回包时使用的 arena。
    bump_: ServerBump,
}

impl DbActor {
    /// handler 主循环：逐条处理命令直到所有发送端被丢弃。
    async fn run_async_(mut self) {
        while let Ok(command_) = self.commands_.recv_async().await {
            self.handle_command_(command_).await;
        }
    }

    /// 分发一条命令并回包。
    async fn handle_command_(&mut self, command_: DbCommand) {
        match command_ {
            DbCommand::Register {
                username_,
                password_hash_,
                token_hash_,
                expires_at_ms_,
                reply_,
            } => {
                let result_ = self
                    .register_async_(&username_, &password_hash_, &token_hash_, expires_at_ms_)
                    .await;
                let _ = reply_.send(result_);
            }
            DbCommand::LookupUser { username_, reply_ } => {
                let result_ = self.lookup_user_async_(&username_).await;
                let _ = reply_.send(result_);
            }
            DbCommand::CreateSession {
                user_id_,
                token_hash_,
                expires_at_ms_,
                reply_,
            } => {
                let result_ = self
                    .create_session_async_(user_id_, &token_hash_, expires_at_ms_)
                    .await;
                let _ = reply_.send(result_);
            }
            DbCommand::RevokeUserSessions { user_id_, reply_ } => {
                let result_ = self.revoke_user_sessions_async_(user_id_).await;
                let _ = reply_.send(result_);
            }
            DbCommand::CreateRoom {
                name_,
                owner_id_,
                reply_,
            } => {
                let result_ = self.create_room_async_(&name_, owner_id_).await;
                let _ = reply_.send(result_);
            }
            DbCommand::JoinRoom {
                user_id_,
                room_id_,
                reply_,
            } => {
                let result_ = self.join_room_async_(user_id_, room_id_).await;
                let _ = reply_.send(result_);
            }
            DbCommand::LeaveRoom {
                user_id_,
                room_id_,
                reply_,
            } => {
                let result_ = self.leave_room_async_(user_id_, room_id_).await;
                let _ = reply_.send(result_);
            }
            DbCommand::CreateChannel {
                room_id_,
                name_,
                kind_,
                reply_,
            } => {
                let result_ = self.create_channel_async_(room_id_, &name_, kind_).await;
                let _ = reply_.send(result_);
            }
        }
    }

    /// 查询某用户名是否已存在。
    async fn user_id_of_username_async_(&self, username_: &str) -> Result<Option<u64>, DbError> {
        let mut rows_ = self
            .connection_
            .query("SELECT id FROM users WHERE username = ?1", [username_])
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        match rows_
            .next()
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?
        {
            Some(row_) => Ok(Some(read_u64_(row_.get_value(0), 0)?)),
            None => Ok(None),
        }
    }

    /// 注册用户与首个会话。
    async fn register_async_(
        &mut self,
        username_: &str,
        password_hash_: &str,
        token_hash_: &str,
        expires_at_ms_: u64,
    ) -> Result<UserInfo<ServerBump>, DbError> {
        if self.user_id_of_username_async_(username_).await?.is_some() {
            return Err(DbError::UsernameTaken);
        }
        let now_ms_ = unix_ms_() as i64;
        self.connection_
            .execute(
                "INSERT INTO users (username, password_hash, created_at) VALUES (?1, ?2, ?3)",
                (username_, password_hash_, now_ms_),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let user_id_ = u64::try_from(self.connection_.last_insert_rowid()).unwrap_or(u64::MAX);
        self.connection_
            .execute(
                "INSERT INTO sessions (token_hash, user_id, expires_at, created_at) \
                 VALUES (?1, ?2, ?3, ?4)",
                (token_hash_, user_id_ as i64, expires_at_ms_ as i64, now_ms_),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        {
            let mut directory_ = self.directory_.write().map_err(|_| DbError::Closed)?;
            directory_.insert_user_(user_id_, username_.to_string());
            let mut sessions_ = self.sessions_.write().map_err(|_| DbError::Closed)?;
            sessions_.insert_(token_hash_.to_string(), user_id_, expires_at_ms_);
        }
        Ok(UserInfo {
            id: user_id_,
            username: abs_str::String::from_str_in(username_, self.bump_.clone()),
        })
    }

    /// 按用户名查询登录记录。
    async fn lookup_user_async_(&self, username_: &str) -> Result<Option<UserAuthRecord>, DbError> {
        let mut rows_ = self
            .connection_
            .query(
                "SELECT id, username, password_hash FROM users WHERE username = ?1",
                [username_],
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let Some(row_) = rows_
            .next()
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?
        else {
            return Ok(None);
        };
        let user_id_ = read_u64_(row_.get_value(0), 0)?;
        let username_ = read_string_(row_.get_value(1), 1)?;
        let password_hash_ = read_string_(row_.get_value(2), 2)?;
        Ok(Some(UserAuthRecord {
            user_id_,
            username_,
            password_hash_,
        }))
    }

    /// 创建会话。
    async fn create_session_async_(
        &mut self,
        user_id_: u64,
        token_hash_: &str,
        expires_at_ms_: u64,
    ) -> Result<(), DbError> {
        let now_ms_ = unix_ms_() as i64;
        self.connection_
            .execute(
                "INSERT INTO sessions (token_hash, user_id, expires_at, created_at) \
                 VALUES (?1, ?2, ?3, ?4)",
                (token_hash_, user_id_ as i64, expires_at_ms_ as i64, now_ms_),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let mut sessions_ = self.sessions_.write().map_err(|_| DbError::Closed)?;
        sessions_.insert_(token_hash_.to_string(), user_id_, expires_at_ms_);
        Ok(())
    }

    /// 撤销用户全部会话。
    async fn revoke_user_sessions_async_(&mut self, user_id_: u64) -> Result<(), DbError> {
        self.connection_
            .execute("DELETE FROM sessions WHERE user_id = ?1", [user_id_ as i64])
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let mut sessions_ = self.sessions_.write().map_err(|_| DbError::Closed)?;
        sessions_.remove_user_(user_id_);
        Ok(())
    }

    /// 房间名是否已存在。
    async fn room_id_of_name_async_(&self, name_: &str) -> Result<Option<u64>, DbError> {
        let mut rows_ = self
            .connection_
            .query("SELECT id FROM rooms WHERE name = ?1", [name_])
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        match rows_
            .next()
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?
        {
            Some(row_) => Ok(Some(read_u64_(row_.get_value(0), 0)?)),
            None => Ok(None),
        }
    }

    /// 创建房间、成员关系与默认频道。
    async fn create_room_async_(
        &mut self,
        name_: &str,
        owner_id_: u64,
    ) -> Result<RoomInfo<ServerBump>, DbError> {
        if self.room_id_of_name_async_(name_).await?.is_some() {
            return Err(DbError::RoomNameTaken);
        }
        let now_ms_ = unix_ms_() as i64;
        self.connection_
            .execute(
                "INSERT INTO rooms (name, owner_id, created_at) VALUES (?1, ?2, ?3)",
                (name_, owner_id_ as i64, now_ms_),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let room_id_ = u64::try_from(self.connection_.last_insert_rowid()).unwrap_or(u64::MAX);
        self.connection_
            .execute(
                "INSERT OR IGNORE INTO memberships (user_id, room_id, joined_at) \
                 VALUES (?1, ?2, ?3)",
                (owner_id_ as i64, room_id_ as i64, now_ms_),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let text_id_ = self
            .insert_channel_row_async_(room_id_, K_SEED_TEXT_CHANNEL, ChannelKind::Text)
            .await?;
        let voice_id_ = self
            .insert_channel_row_async_(room_id_, K_SEED_VOICE_CHANNEL, ChannelKind::Voice)
            .await?;

        let mut directory_ = self.directory_.write().map_err(|_| DbError::Closed)?;
        directory_.insert_room_(room_id_, name_.to_string(), owner_id_);
        directory_.add_member_(room_id_, owner_id_);
        directory_.insert_channel_(
            text_id_,
            room_id_,
            K_SEED_TEXT_CHANNEL.to_string(),
            ChannelKind::Text,
        );
        directory_.insert_channel_(
            voice_id_,
            room_id_,
            K_SEED_VOICE_CHANNEL.to_string(),
            ChannelKind::Voice,
        );
        directory_
            .room_info_(room_id_, owner_id_, self.bump_.clone())
            .ok_or_else(|| DbError::Query("创建房间后目录中找不到该房间".to_string()))
    }

    /// 插入一行频道记录并返回新标识。
    async fn insert_channel_row_async_(
        &mut self,
        room_id_: u64,
        name_: &str,
        kind_: ChannelKind,
    ) -> Result<u64, DbError> {
        let kind_text_ = match kind_ {
            ChannelKind::Text => "text",
            ChannelKind::Voice => "voice",
        };
        self.connection_
            .execute(
                "INSERT INTO channels (room_id, name, kind, created_at) VALUES (?1, ?2, ?3, ?4)",
                (room_id_ as i64, name_, kind_text_, unix_ms_() as i64),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        Ok(u64::try_from(self.connection_.last_insert_rowid()).unwrap_or(u64::MAX))
    }

    /// 加入房间。
    async fn join_room_async_(
        &mut self,
        user_id_: u64,
        room_id_: u64,
    ) -> Result<RoomInfo<ServerBump>, DbError> {
        let exists_ = {
            let directory_ = self.directory_.read().map_err(|_| DbError::Closed)?;
            directory_.has_room_(room_id_)
        };
        if !exists_ {
            return Err(DbError::RoomNotFound);
        }
        self.connection_
            .execute(
                "INSERT OR IGNORE INTO memberships (user_id, room_id, joined_at) \
                 VALUES (?1, ?2, ?3)",
                (user_id_ as i64, room_id_ as i64, unix_ms_() as i64),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let mut directory_ = self.directory_.write().map_err(|_| DbError::Closed)?;
        directory_.add_member_(room_id_, user_id_);
        directory_
            .room_info_(room_id_, user_id_, self.bump_.clone())
            .ok_or(DbError::RoomNotFound)
    }

    /// 离开房间。
    async fn leave_room_async_(&mut self, user_id_: u64, room_id_: u64) -> Result<(), DbError> {
        let exists_ = {
            let directory_ = self.directory_.read().map_err(|_| DbError::Closed)?;
            directory_.has_room_(room_id_)
        };
        if !exists_ {
            return Err(DbError::RoomNotFound);
        }
        self.connection_
            .execute(
                "DELETE FROM memberships WHERE user_id = ?1 AND room_id = ?2",
                (user_id_ as i64, room_id_ as i64),
            )
            .await
            .map_err(|err_| DbError::Query(err_.to_string()))?;
        let mut directory_ = self.directory_.write().map_err(|_| DbError::Closed)?;
        directory_.remove_member_(room_id_, user_id_);
        Ok(())
    }

    /// 在房间内创建频道。
    async fn create_channel_async_(
        &mut self,
        room_id_: u64,
        name_: &str,
        kind_: ChannelKind,
    ) -> Result<ChannelInfo<ServerBump>, DbError> {
        let (room_exists_, name_exists_) = {
            let directory_ = self.directory_.read().map_err(|_| DbError::Closed)?;
            (
                directory_.has_room_(room_id_),
                directory_.channel_name_exists_(room_id_, name_),
            )
        };
        if !room_exists_ {
            return Err(DbError::RoomNotFound);
        }
        if name_exists_ {
            return Err(DbError::ChannelNameTaken);
        }
        let channel_id_ = self
            .insert_channel_row_async_(room_id_, name_, kind_)
            .await?;
        let mut directory_ = self.directory_.write().map_err(|_| DbError::Closed)?;
        directory_.insert_channel_(channel_id_, room_id_, name_.to_string(), kind_);
        directory_
            .channel_(channel_id_, self.bump_.clone())
            .ok_or_else(|| DbError::Query("创建频道后目录中找不到该频道".to_string()))
    }
}

/// 从 Turso `Value` 读取 `u64`。
fn read_u64_(value_: Result<Value, turso::Error>, column_: usize) -> Result<u64, DbError> {
    let value_ = value_.map_err(|err_| DbError::Query(err_.to_string()))?;
    let integer_ = value_
        .as_integer()
        .copied()
        .ok_or_else(|| DbError::Query(format!("第 {column_} 列不是整数")))?;
    u64::try_from(integer_).map_err(|_| DbError::Query(format!("第 {column_} 列整数为负")))
}

/// 从 Turso `Value` 读取文本。
fn read_string_(value_: Result<Value, turso::Error>, column_: usize) -> Result<String, DbError> {
    let value_ = value_.map_err(|err_| DbError::Query(err_.to_string()))?;
    value_
        .as_text()
        .cloned()
        .ok_or_else(|| DbError::Query(format!("第 {column_} 列不是文本")))
}

/// 打开数据库、建表、在空库中预置默认房间，加载缓存并启动 actor。
pub(crate) async fn open_database_(
    path_: &str,
    bump_: ServerBump,
) -> Result<DbInit, ImServerError> {
    let database_ = turso::Builder::new_local(path_)
        .build()
        .await
        .map_err(|err_| ImServerError::database_(err_.to_string()))?;
    let connection_ = database_
        .connect()
        .map_err(|err_| ImServerError::database_(err_.to_string()))?;
    connection_
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS users (\
                 id INTEGER PRIMARY KEY AUTOINCREMENT,\
                 username TEXT NOT NULL UNIQUE,\
                 password_hash TEXT NOT NULL,\
                 created_at INTEGER NOT NULL\
             );\
             CREATE TABLE IF NOT EXISTS sessions (\
                 token_hash TEXT PRIMARY KEY,\
                 user_id INTEGER NOT NULL,\
                 expires_at INTEGER NOT NULL,\
                 created_at INTEGER NOT NULL\
             );\
             CREATE TABLE IF NOT EXISTS rooms (\
                 id INTEGER PRIMARY KEY AUTOINCREMENT,\
                 name TEXT NOT NULL UNIQUE,\
                 owner_id INTEGER NOT NULL,\
                 created_at INTEGER NOT NULL\
             );\
             CREATE TABLE IF NOT EXISTS channels (\
                 id INTEGER PRIMARY KEY AUTOINCREMENT,\
                 room_id INTEGER NOT NULL,\
                 name TEXT NOT NULL,\
                 kind TEXT NOT NULL,\
                 created_at INTEGER NOT NULL,\
                 UNIQUE(room_id, name)\
             );\
             CREATE TABLE IF NOT EXISTS memberships (\
                 user_id INTEGER NOT NULL,\
                 room_id INTEGER NOT NULL,\
                 joined_at INTEGER NOT NULL,\
                 PRIMARY KEY(user_id, room_id)\
             );",
        )
        .await
        .map_err(|err_| ImServerError::database_(err_.to_string()))?;

    let mut directory_ = Directory::new_();
    let mut sessions_ = SessionCache::new_();
    let now_ms_ = unix_ms_();

    // 加载用户。
    {
        let mut rows_ = connection_
            .query("SELECT id, username FROM users", ())
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?;
        while let Some(row_) = rows_
            .next()
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?
        {
            let user_id_ = read_u64_(row_.get_value(0), 0).map_err(DbError::into_im_error_)?;
            let username_ = read_string_(row_.get_value(1), 1).map_err(DbError::into_im_error_)?;
            directory_.insert_user_(user_id_, username_);
        }
    }

    // 加载房间。
    {
        let mut rows_ = connection_
            .query("SELECT id, name, owner_id FROM rooms", ())
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?;
        while let Some(row_) = rows_
            .next()
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?
        {
            let room_id_ = read_u64_(row_.get_value(0), 0).map_err(DbError::into_im_error_)?;
            let name_ = read_string_(row_.get_value(1), 1).map_err(DbError::into_im_error_)?;
            let owner_id_ = read_u64_(row_.get_value(2), 2).map_err(DbError::into_im_error_)?;
            directory_.insert_room_(room_id_, name_, owner_id_);
        }
    }

    // 加载频道。
    {
        let mut rows_ = connection_
            .query(
                "SELECT id, room_id, name, kind FROM channels ORDER BY id",
                (),
            )
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?;
        while let Some(row_) = rows_
            .next()
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?
        {
            let channel_id_ = read_u64_(row_.get_value(0), 0).map_err(DbError::into_im_error_)?;
            let room_id_ = read_u64_(row_.get_value(1), 1).map_err(DbError::into_im_error_)?;
            let name_ = read_string_(row_.get_value(2), 2).map_err(DbError::into_im_error_)?;
            let kind_ = match read_string_(row_.get_value(3), 3)
                .map_err(DbError::into_im_error_)?
                .as_str()
            {
                "text" => ChannelKind::Text,
                "voice" => ChannelKind::Voice,
                _ => {
                    return Err(ImServerError::database_(format!(
                        "频道 {channel_id_} 的种类未知"
                    )));
                }
            };
            directory_.insert_channel_(channel_id_, room_id_, name_, kind_);
        }
    }

    // 加载成员关系。
    {
        let mut rows_ = connection_
            .query("SELECT user_id, room_id FROM memberships", ())
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?;
        while let Some(row_) = rows_
            .next()
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?
        {
            let user_id_ = read_u64_(row_.get_value(0), 0).map_err(DbError::into_im_error_)?;
            let room_id_ = read_u64_(row_.get_value(1), 1).map_err(DbError::into_im_error_)?;
            directory_.add_member_(room_id_, user_id_);
        }
    }

    // 加载有效会话；顺手清理过期会话。
    {
        let mut rows_ = connection_
            .query("SELECT token_hash, user_id, expires_at FROM sessions", ())
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?;
        let mut expired_ = Vec::new();
        while let Some(row_) = rows_
            .next()
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?
        {
            let token_hash_ =
                read_string_(row_.get_value(0), 0).map_err(DbError::into_im_error_)?;
            let user_id_ = read_u64_(row_.get_value(1), 1).map_err(DbError::into_im_error_)?;
            let expires_at_ = read_u64_(row_.get_value(2), 2).map_err(DbError::into_im_error_)?;
            if expires_at_ > now_ms_ {
                sessions_.insert_(token_hash_, user_id_, expires_at_);
            } else {
                expired_.push(token_hash_);
            }
        }
        drop(rows_);
        for token_hash_ in expired_ {
            let _ = connection_
                .execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash_])
                .await;
        }
    }

    // 空库预置默认房间（含一个文字频道与一个语音频道），方便首次启动直接演示。
    if directory_.rooms_for_(0u64, bump_.clone()).is_empty() {
        let now_ms_ = unix_ms_() as i64;
        connection_
            .execute(
                "INSERT INTO rooms (name, owner_id, created_at) VALUES (?1, ?2, ?3)",
                (K_DEFAULT_ROOM_NAME, 0i64, now_ms_),
            )
            .await
            .map_err(|err_| ImServerError::database_(err_.to_string()))?;
        let room_id_ = u64::try_from(connection_.last_insert_rowid()).unwrap_or(u64::MAX);
        directory_.insert_room_(room_id_, K_DEFAULT_ROOM_NAME.to_string(), 0u64);
        for (name_, kind_, kind_text_) in [
            (K_SEED_TEXT_CHANNEL, ChannelKind::Text, "text"),
            (K_SEED_VOICE_CHANNEL, ChannelKind::Voice, "voice"),
        ] {
            connection_
                .execute(
                    "INSERT INTO channels (room_id, name, kind, created_at) \
                     VALUES (?1, ?2, ?3, ?4)",
                    (room_id_ as i64, name_, kind_text_, now_ms_),
                )
                .await
                .map_err(|err_| ImServerError::database_(err_.to_string()))?;
            let channel_id_ = u64::try_from(connection_.last_insert_rowid()).unwrap_or(u64::MAX);
            directory_.insert_channel_(channel_id_, room_id_, name_.to_string(), kind_);
        }
    }

    let directory_: DirectoryHandle = std::sync::Arc::new(std::sync::RwLock::new(directory_));
    let sessions_: SessionHandle = std::sync::Arc::new(std::sync::RwLock::new(sessions_));
    let (sender_, commands_) = new_command_channel_();
    let actor_ = DbActor {
        _database_: database_,
        connection_,
        commands_,
        directory_: directory_.clone(),
        sessions_: sessions_.clone(),
        bump_,
    };
    let runtime_ = abs_art_facade::default_rt_();
    let scope_ = runtime_.local_scope();
    scope_.spawn_local(actor_.run_async_()).detach();
    Ok(DbInit {
        handle_: DbHandle { sender_ },
        directory_,
        sessions_,
    })
}

/// 创建数据库命令队列（owned buffer，`'static`）。
fn new_command_channel_() -> (DbSender, DbReceiver) {
    let buffer_: MpmcBuf<DbCommand, K_DB_COMMAND_CAP> = MpmcBuf::new();
    mpmc_chan::MpmcChan::new(buffer_)
}

/// 会话 TTL（毫秒），暴露给认证 handler 计算过期时间。
pub(crate) fn session_ttl_ms_() -> u64 {
    K_SESSION_TTL_MS
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试内存数据库能创建用户/房间/频道并在重新打开同一文件后恢复。
    /// Test that the in-memory database flow persists users, rooms and channels and that
    /// reopening a file database restores them.
    ///
    /// - 手段：在临时目录打开文件数据库，注册用户、创建房间与频道；释放 actor 后再次
    ///   打开同一路径，读取目录缓存。
    /// - 判断：第二次打开的目录包含该用户、房间与两个频道（默认文字/语音 + 新建频道）。
    ///
    /// - Means: open a file database in a temp directory, register a user, create a room
    ///   and a channel; then reopen the same path and read the directory cache.
    /// - Verdict: the reopened directory contains the user, room and channels.
    #[compio::test]
    async fn database_persists_rooms_and_channels_() {
        let dir_ = std::env::temp_dir().join(format!(
            "im-demo-test-{}-{}.db",
            std::process::id(),
            unix_ms_()
        ));
        let path_ = dir_.to_string_lossy().to_string();
        {
            let init_ = open_database_(
                &path_,
                crate::serving::types::request_bump_().expect("测试 bump 初始化"),
            )
            .await
            .expect("打开数据库");
            let user_ = init_
                .handle_
                .register_(
                    "alice".to_string(),
                    "hash".to_string(),
                    "token-hash".to_string(),
                    9_999_999_999_999u64,
                )
                .await
                .expect("注册用户");
            assert_eq!(user_.username.as_str(), "alice");
            let room_ = init_
                .handle_
                .create_room_("rust".to_string(), user_.id)
                .await
                .expect("创建房间");
            assert_eq!(room_.channels.len(), 2usize);
            let channel_ = init_
                .handle_
                .create_channel_(room_.id, "random".to_string(), ChannelKind::Text)
                .await
                .expect("创建频道");
            assert_eq!(channel_.name.as_str(), "random");
            assert!(
                init_
                    .directory_
                    .read()
                    .expect("读目录")
                    .is_member_(room_.id, user_.id)
            );
        }
        let reopened_ = open_database_(
            &path_,
            crate::serving::types::request_bump_().expect("测试 bump 初始化"),
        )
        .await
        .expect("重新打开数据库");
        let directory_ = reopened_.directory_.read().expect("读目录");
        let rooms_ = directory_.rooms_for_(
            1u64,
            crate::serving::types::request_bump_().expect("测试 bump 初始化"),
        );
        let rust_ = rooms_
            .iter()
            .find(|room_| room_.name.as_str() == "rust")
            .expect("房间应被恢复");
        assert_eq!(rust_.channels.len(), 3usize);
        assert!(
            rust_
                .channels
                .iter()
                .any(|c_| c_.kind == ChannelKind::Text && c_.name.as_str() == "random")
        );
        assert!(
            rust_
                .channels
                .iter()
                .any(|c_| c_.kind == ChannelKind::Voice)
        );
        assert_eq!(directory_.username_(1u64), Some("alice"));
        let _ = std::fs::remove_file(dir_);
    }
}
