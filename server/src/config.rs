//! 服务端配置与运行期常量。
//!
//! 监听地址默认 `0.0.0.0:7777`，数据库文件默认 `im_demo.db`；可分别用命令行
//! `--bind <addr>` / `--db <path>` 或环境变量 `IM_BIND` / `IM_DB` 覆盖，命令行优先于
//! 环境变量。数据库路径传 `:memory:` 可得到进程内数据库（测试用）。
//!
//! # `config`: server configuration and runtime constants
//!
//! The listen address defaults to `0.0.0.0:7777` and the database path to `im_demo.db`;
//! both can be overridden by command-line arguments or environment variables, with the
//! command line winning.

use core::fmt;
use core::time::Duration;
use std::net::SocketAddr;

use pebb_mq::PageSize;

use crate::error::ImServerError;

/// 默认监听地址。
pub(crate) const K_DEFAULT_BIND: &str = "0.0.0.0:7777";

/// 默认 Turso 数据库文件路径。
pub(crate) const K_DEFAULT_DB_PATH: &str = "im_demo.db";

/// 覆盖监听地址的环境变量名。
pub(crate) const K_ENV_BIND: &str = "IM_BIND";

/// 覆盖数据库路径的环境变量名。
pub(crate) const K_ENV_DB: &str = "IM_DB";

/// PEBB 页大小（16 KiB）。
pub(crate) const K_PEBB_PAGE_SIZE: PageSize = PageSize::Z16KB;

/// PEBB 页数硬上限（64 页）。
pub(crate) const K_PEBB_MAX_PAGES: usize = 64usize;

/// PEBB 高水位（48 页）：达到后开始淘汰最远 next-use 的满页。
pub(crate) const K_PEBB_HIGH_WATER: usize = 48usize;

/// 单次 PEBB 读写的批量元素数上限（避免一次借出过多槽位）。
pub(crate) const K_PEBB_BATCH_ITEMS: usize = 16usize;

/// 频道空闲时写入 `ChannelEvent::Ping` 的间隔（约 3 秒）。
pub(crate) const K_PING_INTERVAL: Duration = Duration::from_secs(3u64);

/// 会话有效期：30 天。
pub(crate) const K_SESSION_TTL_MS: u64 = 30u64 * 24u64 * 60u64 * 60u64 * 1000u64;

/// 传输层每条连接读写 ring 的容量。
pub(crate) const K_CONN_RING_CAP: usize = 64usize * 1024usize;

/// 每条连接 smux listener 预保留的子流槽位数量。
pub(crate) const K_LISTEN_RESERVE: usize = 16usize;

/// 房间/频道 actor 命令队列容量（2 的幂）。
pub(crate) const K_CHANNEL_COMMAND_CAP: usize = 256usize;

/// 数据库 actor 命令队列容量（2 的幂）。
pub(crate) const K_DB_COMMAND_CAP: usize = 256usize;

/// 服务端监听与存储配置。
///
/// # Examples
///
/// ```
/// use im_server::ServerConfig;
///
/// let config = ServerConfig::default();
/// assert_eq!(config.bind_addr().to_string(), "0.0.0.0:7777");
/// assert_eq!(config.db_path(), "im_demo.db");
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerConfig {
    /// 监听地址。
    bind_addr_: SocketAddr,

    /// Turso 数据库文件路径（或 `:memory:`）。
    db_path_: String,
}

impl ServerConfig {
    /// 用给定的监听地址构造配置，数据库路径取默认值 `im_demo.db`。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_server::ServerConfig;
    ///
    /// let addr = "127.0.0.1:9000".parse().expect("合法地址");
    /// let config = ServerConfig::new(addr);
    /// assert_eq!(config.bind_addr(), addr);
    /// assert_eq!(config.db_path(), "im_demo.db");
    /// ```
    pub fn new(bind_addr: SocketAddr) -> Self {
        Self::with_db_path(bind_addr, K_DEFAULT_DB_PATH)
    }

    /// 用给定监听地址与数据库路径构造配置。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_server::ServerConfig;
    ///
    /// let addr = "127.0.0.1:9000".parse().expect("合法地址");
    /// let config = ServerConfig::with_db_path(addr, ":memory:");
    /// assert_eq!(config.db_path(), ":memory:");
    /// ```
    pub fn with_db_path(bind_addr: SocketAddr, db_path: impl Into<String>) -> Self {
        ServerConfig {
            bind_addr_: bind_addr,
            db_path_: db_path.into(),
        }
    }

    /// 返回监听地址。
    pub fn bind_addr(&self) -> SocketAddr {
        self.bind_addr_
    }

    /// 返回数据库路径。
    pub fn db_path(&self) -> &str {
        &self.db_path_
    }

    /// 从命令行参数、`IM_BIND` 与 `IM_DB` 环境变量解析配置。
    ///
    /// 支持 `--bind <addr>` / `--bind=<addr>` 与 `--db <path>` / `--db=<path>`；命令行
    /// 优先于环境变量。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_server::ServerConfig;
    ///
    /// let config = ServerConfig::from_env_and_args([
    ///     "im_server",
    ///     "--bind",
    ///     "127.0.0.1:9001",
    ///     "--db",
    ///     ":memory:",
    /// ])
    /// .expect("合法参数");
    /// assert_eq!(config.bind_addr().to_string(), "127.0.0.1:9001");
    /// assert_eq!(config.db_path(), ":memory:");
    /// ```
    pub fn from_env_and_args<I, S>(args: I) -> Result<Self, ImServerError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let env_bind = std::env::var(K_ENV_BIND).ok();
        let env_db = std::env::var(K_ENV_DB).ok();
        Self::from_args_and_env_(args, env_bind.as_deref(), env_db.as_deref())
    }

    /// 从参数列表与显式环境变量值解析配置；便于测试隔离环境变量。
    pub(crate) fn from_args_and_env_<I, S>(
        args: I,
        env_bind: Option<&str>,
        env_db: Option<&str>,
    ) -> Result<Self, ImServerError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter();
        // 第一项是程序名，跳过。
        let _ = iter.next();
        let mut arg_bind: Option<String> = None;
        let mut arg_db: Option<String> = None;
        while let Some(arg) = iter.next() {
            let arg = arg.as_ref();
            if arg == "--bind" {
                let value = iter
                    .next()
                    .ok_or_else(|| ImServerError::invalid_bind_("--bind 缺少地址参数"))?;
                arg_bind = Some(value.as_ref().to_string());
            } else if let Some(value) = arg.strip_prefix("--bind=") {
                arg_bind = Some(value.to_string());
            } else if arg == "--db" {
                let value = iter
                    .next()
                    .ok_or_else(|| ImServerError::invalid_bind_("--db 缺少路径参数"))?;
                arg_db = Some(value.as_ref().to_string());
            } else if let Some(value) = arg.strip_prefix("--db=") {
                arg_db = Some(value.to_string());
            } else if arg.starts_with("--bind") || arg.starts_with("--db") {
                return Err(ImServerError::invalid_bind_(arg));
            }
        }
        let bind_text = match (arg_bind, env_bind) {
            (Some(value), _) => value,
            (None, Some(value)) => value.to_string(),
            (None, None) => K_DEFAULT_BIND.to_string(),
        };
        let db_path = match (arg_db, env_db) {
            (Some(value), _) => value,
            (None, Some(value)) => value.to_string(),
            (None, None) => K_DEFAULT_DB_PATH.to_string(),
        };
        if db_path.is_empty() {
            return Err(ImServerError::invalid_bind_("数据库路径不能为空"));
        }
        let bind_addr_ = bind_text
            .parse::<SocketAddr>()
            .map_err(|_| ImServerError::invalid_bind_(&bind_text))?;
        Ok(ServerConfig {
            bind_addr_,
            db_path_: db_path,
        })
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
        ServerConfig {
            bind_addr_,
            db_path_: K_DEFAULT_DB_PATH.to_string(),
        }
    }
}

impl fmt::Display for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (db: {})", self.bind_addr_, self.db_path_)
    }
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试默认配置监听 `0.0.0.0:7777` 并使用默认数据库路径。
    /// Test that the default configuration uses `0.0.0.0:7777` and the default database
    /// path.
    ///
    /// - 手段：读取 `ServerConfig::default()` 的地址、路径与 `Display` 文本。
    /// - 判断：地址端口为 7777，路径等于 `im_demo.db`。
    ///
    /// - Means: read address, path and display text of `ServerConfig::default()`.
    /// - Verdict: port is 7777 and the path equals `im_demo.db`.
    #[test]
    fn default_bind_is_7777_() {
        let config = ServerConfig::default();
        assert_eq!(config.bind_addr().to_string(), "0.0.0.0:7777");
        assert_eq!(config.bind_addr().port(), 7777u16);
        assert_eq!(config.db_path(), "im_demo.db");
    }

    /// 测试 `--bind` / `--db` 参数与环境变量覆盖默认值。
    /// Test that `--bind`/`--db` arguments and environment variables override defaults.
    ///
    /// - 手段：分别传入两种参数形式与环境变量，解析后读取地址与路径。
    /// - 判断：三种写法的解析结果都与给定值一致。
    ///
    /// - Means: pass both argument forms and environment variables, then read results.
    /// - Verdict: all spellings resolve to the given values.
    #[test]
    fn bind_and_db_argument_forms_() {
        let a = ServerConfig::from_args_and_env_(
            [
                "im_server",
                "--bind",
                "127.0.0.1:9001",
                "--db",
                ":memory:",
            ],
            None,
            None,
        )
        .expect("--bind 形式应成功");
        assert_eq!(a.bind_addr().to_string(), "127.0.0.1:9001");
        assert_eq!(a.db_path(), ":memory:");

        let b = ServerConfig::from_args_and_env_(
            ["im_server", "--bind=127.0.0.1:9002", "--db=/tmp/im.db"],
            None,
            None,
        )
        .expect("--bind= 形式应成功");
        assert_eq!(b.bind_addr().to_string(), "127.0.0.1:9002");
        assert_eq!(b.db_path(), "/tmp/im.db");

        let c = ServerConfig::from_args_and_env_(["im_server"], Some("127.0.0.1:9003"), Some("x.db"))
            .expect("环境变量形式应成功");
        assert_eq!(c.bind_addr().to_string(), "127.0.0.1:9003");
        assert_eq!(c.db_path(), "x.db");
    }

    /// 测试命令行参数优先于环境变量，非法地址返回错误而不是回退默认值。
    /// Test that arguments win over the environment and invalid input is an error.
    ///
    /// - 手段：同时给出参数与环境变量；再给非法地址、缺失参数值与空数据库路径。
    /// - 判断：前者采用参数值；后者都返回 `Err`。
    ///
    /// - Means: supply both argument and environment, then invalid inputs.
    /// - Verdict: the former uses the argument; the latter all return `Err`.
    #[test]
    fn argument_precedence_and_invalid_() {
        let config = ServerConfig::from_args_and_env_(
            [
                "im_server",
                "--bind",
                "127.0.0.1:9100",
                "--db",
                "a.db",
            ],
            Some("127.0.0.1:9200"),
            Some("b.db"),
        )
        .expect("参数应优先于环境变量");
        assert_eq!(config.bind_addr().to_string(), "127.0.0.1:9100");
        assert_eq!(config.db_path(), "a.db");

        let err = ServerConfig::from_args_and_env_(["im_server", "--bind", "not-an-addr"], None, None)
            .expect_err("非法地址应报错");
        assert!(err.to_string().contains("not-an-addr"));

        let missing = ServerConfig::from_args_and_env_(["im_server", "--bind"], None, None)
            .expect_err("缺少参数值应报错");
        assert!(missing.to_string().contains("--bind"));

        let missing_db = ServerConfig::from_args_and_env_(["im_server", "--db"], None, None)
            .expect_err("缺少数据库路径应报错");
        assert!(missing_db.to_string().contains("--db"));

        let empty_db = ServerConfig::from_args_and_env_(["im_server", "--db="], None, None)
            .expect_err("空数据库路径应报错");
        assert!(empty_db.to_string().contains("数据库路径"));
    }
}
