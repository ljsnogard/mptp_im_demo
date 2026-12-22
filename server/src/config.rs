//! 服务端配置与运行期常量。
//!
//! 监听地址默认 `0.0.0.0:7777`；可用命令行 `--bind <addr>` / `--bind=<addr>` 或环境变量
//! `IM_BIND` 覆盖，命令行优先于环境变量。
//!
//! # `config`: server configuration and runtime constants
//!
//! The listen address defaults to `0.0.0.0:7777` and can be overridden by `--bind` or the
//! `IM_BIND` environment variable; command-line arguments win over the environment.

use core::fmt;
use core::time::Duration;
use std::net::SocketAddr;

use pebb_mq::PageSize;

use crate::error::ImServerError;

/// 默认监听地址。
pub(crate) const K_DEFAULT_BIND: &str = "0.0.0.0:7777";

/// 覆盖监听地址的环境变量名。
pub(crate) const K_ENV_BIND: &str = "IM_BIND";

/// PEBB 页大小（16 KiB）。
pub(crate) const K_PEBB_PAGE_SIZE: PageSize = PageSize::Z16KB;

/// PEBB 页数硬上限（64 页）。
pub(crate) const K_PEBB_MAX_PAGES: usize = 64usize;

/// PEBB 高水位（48 页）：达到后开始淘汰最远 next-use 的满页。
pub(crate) const K_PEBB_HIGH_WATER: usize = 48usize;

/// 单次 PEBB 读写的批量元素数上限（避免一次借出过多槽位）。
pub(crate) const K_PEBB_BATCH_ITEMS: usize = 16usize;

/// 房间空闲时写入 `RoomEvent::Ping` 的间隔（约 3 秒）。
pub(crate) const K_PING_INTERVAL: Duration = Duration::from_secs(3u64);

/// `ChatPost.sender` 的最大 UTF-8 字节数。
pub(crate) const K_MAX_POST_SENDER_BYTES: usize = 64usize;

/// `ChatPost.text` 的最大 UTF-8 字节数。
pub(crate) const K_MAX_POST_TEXT_BYTES: usize = 4096usize;

/// 传输层每条连接读写 ring 的容量。
pub(crate) const K_CONN_RING_CAP: usize = 64usize * 1024usize;

/// 每条连接 smux listener 预保留的子流槽位数量。
pub(crate) const K_LISTEN_RESERVE: usize = 16usize;

/// 服务端监听配置。
///
/// # Examples
///
/// ```
/// use im_server::ServerConfig;
///
/// let config = ServerConfig::default();
/// assert_eq!(config.bind_addr().to_string(), "0.0.0.0:7777");
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    /// 监听地址。
    bind_addr_: SocketAddr,
}

impl ServerConfig {
    /// 用给定的监听地址构造配置。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_server::ServerConfig;
    ///
    /// let addr = "127.0.0.1:9000".parse().expect("合法地址");
    /// let config = ServerConfig::new(addr);
    /// assert_eq!(config.bind_addr(), addr);
    /// ```
    pub fn new(bind_addr: SocketAddr) -> Self {
        ServerConfig {
            bind_addr_: bind_addr,
        }
    }

    /// 返回监听地址。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_server::ServerConfig;
    ///
    /// let config = ServerConfig::new("127.0.0.1:7778".parse().expect("合法地址"));
    /// assert_eq!(config.bind_addr().port(), 7778);
    /// ```
    pub fn bind_addr(&self) -> SocketAddr {
        self.bind_addr_
    }

    /// 从命令行参数与 `IM_BIND` 环境变量解析配置。
    ///
    /// 参数列表按 `std::env::args()` 的形状传入（第一项是程序名）；支持 `--bind <addr>`
    /// 与 `--bind=<addr>`。未提供时读取 `IM_BIND`，仍为空则用默认地址 `0.0.0.0:7777`。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_server::ServerConfig;
    ///
    /// let config = ServerConfig::from_env_and_args(["im_server", "--bind", "127.0.0.1:9001"])
    ///     .expect("合法参数");
    /// assert_eq!(config.bind_addr().to_string(), "127.0.0.1:9001");
    /// ```
    pub fn from_env_and_args<I, S>(args: I) -> Result<Self, ImServerError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let env_bind = std::env::var(K_ENV_BIND).ok();
        Self::from_args_and_env_(args, env_bind.as_deref())
    }

    /// 从参数列表与显式环境变量值解析配置；便于测试隔离环境变量。
    pub(crate) fn from_args_and_env_<I, S>(
        args: I,
        env_bind: Option<&str>,
    ) -> Result<Self, ImServerError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter();
        // 第一项是程序名，跳过。
        let _ = iter.next();
        let mut arg_bind: Option<String> = None;
        while let Some(arg) = iter.next() {
            let arg = arg.as_ref();
            if arg == "--bind" {
                let value = iter
                    .next()
                    .ok_or_else(|| ImServerError::invalid_bind_("--bind 缺少地址参数"))?;
                arg_bind = Some(value.as_ref().to_string());
            } else if let Some(value) = arg.strip_prefix("--bind=") {
                arg_bind = Some(value.to_string());
            } else if arg.starts_with("--bind") {
                return Err(ImServerError::invalid_bind_(arg));
            }
        }
        let text = match (arg_bind, env_bind) {
            (Some(value), _) => value,
            (None, Some(value)) => value.to_string(),
            (None, None) => K_DEFAULT_BIND.to_string(),
        };
        let bind_addr_ = text
            .parse::<SocketAddr>()
            .map_err(|_| ImServerError::invalid_bind_(&text))?;
        Ok(ServerConfig { bind_addr_ })
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        // 默认地址是编译期常量，解析失败只可能是常量写错；这里用 match 显式返回回退，
        // 避免在库代码里 panic。
        let bind_addr_ = match K_DEFAULT_BIND.parse::<SocketAddr>() {
            Ok(addr) => addr,
            Err(_) => SocketAddr::from(([0, 0, 0, 0], 7777u16)),
        };
        ServerConfig { bind_addr_ }
    }
}

impl fmt::Display for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.bind_addr_)
    }
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试默认配置监听 `0.0.0.0:7777`。
    /// Test that the default configuration listens on `0.0.0.0:7777`.
    ///
    /// - 手段：读取 `ServerConfig::default()` 的地址与端口。
    /// - 判断：地址文本等于 `0.0.0.0:7777`。
    ///
    /// - Means: read the address and port of `ServerConfig::default()`.
    /// - Verdict: the address text equals `0.0.0.0:7777`.
    #[test]
    fn default_bind_is_7777_() {
        let config = ServerConfig::default();
        assert_eq!(config.bind_addr().to_string(), "0.0.0.0:7777");
        assert_eq!(config.to_string(), "0.0.0.0:7777");
    }

    /// 测试 `--bind` 参数与 `--bind=` 形式都能覆盖默认地址。
    /// Test that both `--bind <addr>` and `--bind=<addr>` override the default address.
    ///
    /// - 手段：分别传入两种参数形式，解析后读取地址。
    /// - 判断：三种写法的解析结果都与给定地址一致。
    ///
    /// - Means: pass both argument forms and read the parsed address.
    /// - Verdict: all three spellings resolve to the given address.
    #[test]
    fn bind_argument_forms_() {
        let a = ServerConfig::from_args_and_env_(["im_server", "--bind", "127.0.0.1:9001"], None)
            .expect("--bind 形式应成功");
        assert_eq!(a.bind_addr().to_string(), "127.0.0.1:9001");

        let b = ServerConfig::from_args_and_env_(["im_server", "--bind=127.0.0.1:9002"], None)
            .expect("--bind= 形式应成功");
        assert_eq!(b.bind_addr().to_string(), "127.0.0.1:9002");

        let c = ServerConfig::from_args_and_env_(["im_server"], Some("127.0.0.1:9003"))
            .expect("环境变量形式应成功");
        assert_eq!(c.bind_addr().to_string(), "127.0.0.1:9003");
    }

    /// 测试命令行参数优先于环境变量，非法地址返回错误而不是回退默认值。
    /// Test that arguments win over the environment and an invalid address is an error.
    ///
    /// - 手段：同时给出参数与环境变量；再给一个非法地址文本。
    /// - 判断：前者采用参数值；后者返回 `Err` 且错误文本包含原始输入。
    ///
    /// - Means: supply both argument and environment, then supply an invalid address.
    /// - Verdict: the former uses the argument; the latter returns `Err` mentioning the input.
    #[test]
    fn argument_precedence_and_invalid_() {
        let config = ServerConfig::from_args_and_env_(
            ["im_server", "--bind", "127.0.0.1:9100"],
            Some("127.0.0.1:9200"),
        )
        .expect("参数应优先于环境变量");
        assert_eq!(config.bind_addr().to_string(), "127.0.0.1:9100");

        let err = ServerConfig::from_args_and_env_(["im_server", "--bind", "not-an-addr"], None)
            .expect_err("非法地址应报错");
        assert!(err.to_string().contains("not-an-addr"));

        let missing = ServerConfig::from_args_and_env_(["im_server", "--bind"], None)
            .expect_err("缺少参数值应报错");
        assert!(missing.to_string().contains("--bind"));
    }
}
