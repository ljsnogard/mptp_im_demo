//! 服务端统一错误类型。
//!
//! 所有库内错误都经由 [`ImServerError`] 向外传播；它实现 `Display` 与
//! `std::error::Error`，保留底层 `std::io::Error` / `pebb_mq::PebbConfigError` 作为
//! `source`。业务 handler 的输入错误使用各自的 `TrReplyError` / `RpcError` 映射成
//! 线上状态码，不经过本类型。
//!
//! # `error`: the unified server error
//!
//! Every library error travels as [`ImServerError`], which implements `Display` and
//! `std::error::Error` and keeps underlying IO / PEBB / database details in its message.

use core::fmt;

use pebb_mq::PebbConfigError;

/// 服务端错误的内部类别；对外只暴露 [`ImServerError`] 这一种类型。
#[derive(Debug)]
pub(crate) enum ImServerErrorKind_ {
    /// 监听地址或路径文本非法。
    InvalidBind {
        /// 原始文本。
        value_: String,
    },

    /// 监听地址绑定失败。
    Bind {
        /// 绑定用的地址文本。
        addr_: String,
        /// 底层 IO 错误。
        source_: std::io::Error,
    },

    /// 异步运行时构造失败。
    RuntimeBuild {
        /// 底层 IO 错误。
        source_: std::io::Error,
    },

    /// 传输层 ring 装配失败。
    RingSetup {
        /// 诊断信息。
        detail_: String,
    },

    /// smux 握手失败。
    Handshake {
        /// 诊断信息。
        detail_: String,
    },

    /// smux 垛口绑定失败。
    DockBind {
        /// 诊断信息。
        detail_: String,
    },

    /// 服务端 router 装配失败。
    RouterBuild {
        /// 诊断信息。
        detail_: String,
    },

    /// 请求处理 / 监听循环失败。
    Serve {
        /// 诊断信息。
        detail_: String,
    },

    /// PEBB 配置非法。
    PebbConfig {
        /// 底层 PEBB 配置错误。
        source_: PebbConfigError,
    },

    /// PEBB 写入失败。
    PebbWrite {
        /// 诊断信息。
        detail_: String,
    },

    /// PEBB 读取失败。
    PebbRead {
        /// 诊断信息。
        detail_: String,
    },

    /// 频道 actor 已退出或命令通道关闭。
    ChannelClosed,

    /// 命令回复通道被丢弃（actor 未回复）。
    ReplyChannelClosed,

    /// 数据库（Turso）初始化或查询失败。
    Database {
        /// 诊断信息。
        detail_: String,
    },

    /// 密码哈希 / 校验所依赖的线程池任务失败。
    Hash {
        /// 诊断信息。
        detail_: String,
    },
}

/// 服务端统一错误。
///
/// 它携带足以定位问题的上下文；`Display` 只给出简短文本，底层错误经 `source()` 暴露。
///
/// # Examples
///
/// ```
/// use im_server::{ImServerError, ServerConfig};
///
/// let err: ImServerError = ServerConfig::from_env_and_args(["im_server", "--bind", "not-an-addr"])
///     .expect_err("非法地址应当报错");
/// assert!(err.to_string().contains("not-an-addr"));
/// ```
#[derive(Debug)]
pub struct ImServerError {
    /// 错误类别与上下文。
    kind_: ImServerErrorKind_,
}

impl ImServerError {
    /// 由内部类别构造。
    pub(crate) fn new_(kind_: ImServerErrorKind_) -> Self {
        ImServerError { kind_ }
    }

    /// 监听地址等文本参数非法。
    pub(crate) fn invalid_bind_(value_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::InvalidBind {
            value_: value_.into(),
        })
    }

    /// 监听地址绑定失败。
    pub(crate) fn bind_(addr_: impl Into<String>, source_: std::io::Error) -> Self {
        Self::new_(ImServerErrorKind_::Bind {
            addr_: addr_.into(),
            source_,
        })
    }

    /// 异步运行时构造失败。
    pub(crate) fn runtime_build_(source_: std::io::Error) -> Self {
        Self::new_(ImServerErrorKind_::RuntimeBuild { source_ })
    }

    /// 传输层 ring 装配失败。
    pub(crate) fn ring_setup_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::RingSetup {
            detail_: detail_.into(),
        })
    }

    /// smux 握手失败。
    pub(crate) fn handshake_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::Handshake {
            detail_: detail_.into(),
        })
    }

    /// smux 垛口绑定失败。
    pub(crate) fn dock_bind_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::DockBind {
            detail_: detail_.into(),
        })
    }

    /// router 装配失败。
    pub(crate) fn router_build_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::RouterBuild {
            detail_: detail_.into(),
        })
    }

    /// 监听 / 服务循环失败。
    pub(crate) fn serve_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::Serve {
            detail_: detail_.into(),
        })
    }

    /// PEBB 配置非法。
    pub(crate) fn pebb_config_(source_: PebbConfigError) -> Self {
        Self::new_(ImServerErrorKind_::PebbConfig { source_ })
    }

    /// PEBB 写入失败。
    pub(crate) fn pebb_write_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::PebbWrite {
            detail_: detail_.into(),
        })
    }

    /// PEBB 读取失败。
    pub(crate) fn pebb_read_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::PebbRead {
            detail_: detail_.into(),
        })
    }

    /// 频道 actor 已关闭。
    pub(crate) fn channel_closed_() -> Self {
        Self::new_(ImServerErrorKind_::ChannelClosed)
    }

    /// 命令回复通道被丢弃。
    pub(crate) fn reply_channel_closed_() -> Self {
        Self::new_(ImServerErrorKind_::ReplyChannelClosed)
    }

    /// 数据库操作失败。
    pub(crate) fn database_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::Database {
            detail_: detail_.into(),
        })
    }

    /// 哈希线程池任务失败。
    pub(crate) fn hash_(detail_: impl Into<String>) -> Self {
        Self::new_(ImServerErrorKind_::Hash {
            detail_: detail_.into(),
        })
    }
}

impl fmt::Display for ImServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind_ {
            ImServerErrorKind_::InvalidBind { value_ } => {
                write!(f, "非法参数：{value_}")
            }
            ImServerErrorKind_::Bind { addr_, source_ } => {
                write!(f, "绑定监听地址 {addr_} 失败：{source_}")
            }
            ImServerErrorKind_::RuntimeBuild { source_ } => {
                write!(f, "构造异步运行时失败：{source_}")
            }
            ImServerErrorKind_::RingSetup { detail_ } => {
                write!(f, "装配传输层 ring 失败：{detail_}")
            }
            ImServerErrorKind_::Handshake { detail_ } => {
                write!(f, "smux 握手失败：{detail_}")
            }
            ImServerErrorKind_::DockBind { detail_ } => {
                write!(f, "smux 垛口绑定失败：{detail_}")
            }
            ImServerErrorKind_::RouterBuild { detail_ } => {
                write!(f, "装配 MPTP router 失败：{detail_}")
            }
            ImServerErrorKind_::Serve { detail_ } => {
                write!(f, "服务循环失败：{detail_}")
            }
            ImServerErrorKind_::PebbConfig { source_ } => {
                write!(f, "PEBB 配置非法：{source_}")
            }
            ImServerErrorKind_::PebbWrite { detail_ } => {
                write!(f, "PEBB 写入失败：{detail_}")
            }
            ImServerErrorKind_::PebbRead { detail_ } => {
                write!(f, "PEBB 读取失败：{detail_}")
            }
            ImServerErrorKind_::ChannelClosed => {
                write!(f, "频道 actor 已关闭")
            }
            ImServerErrorKind_::ReplyChannelClosed => {
                write!(f, "频道 actor 的回复通道已关闭")
            }
            ImServerErrorKind_::Database { detail_ } => {
                write!(f, "数据库操作失败：{detail_}")
            }
            ImServerErrorKind_::Hash { detail_ } => {
                write!(f, "密码哈希任务失败：{detail_}")
            }
        }
    }
}

impl std::error::Error for ImServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind_ {
            ImServerErrorKind_::Bind { source_, .. }
            | ImServerErrorKind_::RuntimeBuild { source_ } => Some(source_),
            ImServerErrorKind_::PebbConfig { source_ } => Some(source_),
            _ => None,
        }
    }
}
