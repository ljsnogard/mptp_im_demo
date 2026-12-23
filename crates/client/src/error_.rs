//! 客户端公共错误类型。

use core::fmt;

/// [`crate::start`] 失败的原因。
///
/// # Examples
///
/// ```
/// use im_client::{StartError, start};
///
/// let error = start(String::new()).unwrap_err();
/// assert!(matches!(error, StartError::InvalidServer(_)));
/// assert!(!error.to_string().is_empty());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// 服务器地址为空，或不是 `host:port` / `[ipv6]:port` 形式。
    InvalidServer(String),

    /// SOCKS5 代理配置无效（地址、端口或凭据格式不正确）。
    InvalidProxy(String),

    /// 后台连接线程未能启动（例如操作系统线程资源不足）。
    SpawnFailed(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::InvalidServer(detail) => {
                write!(f, "启动 IM 客户端失败：服务器地址无效（{detail}）")
            }
            StartError::InvalidProxy(detail) => {
                write!(f, "启动 IM 客户端失败：SOCKS5 代理配置无效（{detail}）")
            }
            StartError::SpawnFailed(detail) => {
                write!(f, "启动 IM 客户端失败：无法创建后台连接线程（{detail}）")
            }
        }
    }
}

impl std::error::Error for StartError {}

/// 向客户端命令通道提交操作失败的原因。
///
/// # Examples
///
/// ```
/// use im_client::SendError;
///
/// assert!(SendError::Closed.to_string().contains("关闭"));
/// assert!(SendError::Busy.to_string().contains("已满"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// 后台连接线程已退出（连接关闭，或尚未连上就释放），命令通道不再可用。
    Closed,

    /// 命令通道已满，调用方应稍后重试。
    Busy,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::Closed => write!(f, "提交操作失败：连接已关闭"),
            SendError::Busy => write!(f, "提交操作失败：客户端命令队列已满，请稍后重试"),
        }
    }
}

impl std::error::Error for SendError {}
