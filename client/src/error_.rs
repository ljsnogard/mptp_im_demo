//! 客户端公共错误类型。

use core::fmt;

/// [`crate::start`] 失败的原因。
///
/// # Examples
///
/// ```
/// use im_client::{StartError, start};
///
/// let error = start(String::new(), "alice".to_string()).unwrap_err();
/// assert!(matches!(error, StartError::InvalidServer(_)));
/// assert!(!error.to_string().is_empty());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// 服务器地址为空，或不是 `host:port` / `[ipv6]:port` 形式。
    InvalidServer(String),

    /// 昵称为空（或只包含空白字符）。
    InvalidNickname,

    /// 后台连接线程未能启动（例如操作系统线程资源不足）。
    SpawnFailed(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::InvalidServer(detail) => {
                write!(f, "启动 IM 客户端失败：服务器地址无效（{detail}）")
            }
            StartError::InvalidNickname => {
                write!(f, "启动 IM 客户端失败：昵称不能为空")
            }
            StartError::SpawnFailed(detail) => {
                write!(f, "启动 IM 客户端失败：无法创建后台连接线程（{detail}）")
            }
        }
    }
}

impl std::error::Error for StartError {}

/// [`crate::ChatConnection::send_text`] 失败的原因。
///
/// # Examples
///
/// ```
/// use im_client::SendError;
///
/// let error = SendError::Closed;
/// assert!(error.to_string().contains("关闭"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// 后台连接线程已退出（连接关闭，或尚未连上就释放），命令通道不再可用。
    Closed,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::Closed => write!(f, "发送消息失败：连接已关闭"),
        }
    }
}

impl std::error::Error for SendError {}
