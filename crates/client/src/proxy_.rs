//! 启动选项与 SOCKS5 代理配置。

use crate::error_::StartError;

/// SOCKS5 代理配置。
///
/// 代理由 [`crate::Socks5Proxy`] 表示：默认使用无认证方式，也可以通过
/// [`Socks5Proxy::with_auth`] 提供用户名密码。目标服务器主机名会作为域名发送给
/// 代理，由代理解析，因此适合配合 `socks5h://` 语义使用。
///
/// # Examples
///
/// ```
/// use im_client::Socks5Proxy;
///
/// let proxy = Socks5Proxy::parse("127.0.0.1:1080")?.unwrap();
/// assert_eq!(proxy.host, "127.0.0.1");
/// assert_eq!(proxy.port, 1080);
/// # Ok::<(), im_client::StartError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Socks5Proxy {
    /// 代理主机：IPv4、IPv6（不带方括号）或域名。
    pub host: String,
    /// 代理端口。
    pub port: u16,
    /// 可选的 SOCKS5 用户名密码认证用户名。
    pub username: Option<String>,
    /// 可选的 SOCKS5 用户名密码认证密码；与 `username` 同时设置。
    pub password: Option<String>,
}

impl Socks5Proxy {
    /// 创建无认证的 SOCKS5 代理配置。
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            username: None,
            password: None,
        }
    }

    /// 为代理配置加上用户名密码认证。
    pub fn with_auth(mut self, username: impl Into<String>, password: impl Into<String>) -> Self {
        self.username = Some(username.into());
        self.password = Some(password.into());
        self
    }

    /// 解析用户输入的代理地址。
    ///
    /// 空字符串返回 `Ok(None)`，表示不使用代理。支持以下形式：
    ///
    /// - `host:port`
    /// - `socks5://host:port`、`socks5h://host:port`
    /// - `user:password@host:port`，以及带 `socks5://` / `socks5h://` 前缀的形式
    /// - IPv6 主机使用方括号，例如 `[::1]:1080`
    ///
    /// # Errors
    ///
    /// 地址、端口或凭据格式不合法时返回 [`StartError::InvalidProxy`]。
    ///
    /// # Examples
    ///
    /// ```
    /// use im_client::Socks5Proxy;
    ///
    /// let proxy = Socks5Proxy::parse("socks5://alice:secret@127.0.0.1:1080")?
    ///     .expect("非空代理地址应被解析");
    /// assert_eq!(proxy.username.as_deref(), Some("alice"));
    /// assert_eq!(proxy.password.as_deref(), Some("secret"));
    /// assert!(Socks5Proxy::parse("   ")?.is_none());
    /// # Ok::<(), im_client::StartError>(())
    /// ```
    pub fn parse(text: &str) -> Result<Option<Self>, StartError> {
        let mut text_ = text.trim();
        if text_.is_empty() {
            return Ok(None);
        }
        for prefix_ in ["socks5://", "socks5h://"] {
            if let Some(rest_) = text_.strip_prefix(prefix_) {
                text_ = rest_;
                break;
            }
        }
        let (auth_, address_) = match text_.rsplit_once('@') {
            Some((auth_, address_)) => (Some(auth_), address_),
            None => (None, text_),
        };
        let (host_, port_) = split_host_port_(address_).map_err(StartError::InvalidProxy)?;
        let (username_, password_) = match auth_ {
            Some(auth_) => {
                let (username_, password_) = auth_.split_once(':').ok_or_else(|| {
                    StartError::InvalidProxy(format!(
                        "SOCKS5 代理凭据应形如 user:password，实际为 {auth_:?}"
                    ))
                })?;
                if username_.is_empty() || password_.is_empty() {
                    return Err(StartError::InvalidProxy(format!(
                        "SOCKS5 代理用户名和密码不能为空：{auth_:?}"
                    )));
                }
                (Some(username_.to_string()), Some(password_.to_string()))
            }
            None => (None, None),
        };
        let proxy_ = Self {
            host: host_,
            port: port_,
            username: username_,
            password: password_,
        };
        proxy_.validate_()?;
        Ok(Some(proxy_))
    }

    /// 校验代理配置，供 `start_with_options` 在启动后台线程前使用。
    pub(crate) fn validate_(&self) -> Result<(), StartError> {
        if self.host.trim().is_empty() {
            return Err(StartError::InvalidProxy(
                "SOCKS5 代理主机不能为空".to_string(),
            ));
        }
        if self.host.chars().any(char::is_whitespace) {
            return Err(StartError::InvalidProxy(format!(
                "SOCKS5 代理主机 {:?} 不能包含空白字符",
                self.host
            )));
        }
        if self.port == 0 {
            return Err(StartError::InvalidProxy(
                "SOCKS5 代理端口必须在 1–65535 之间".to_string(),
            ));
        }
        if self.username.is_some() != self.password.is_some() {
            return Err(StartError::InvalidProxy(
                "SOCKS5 代理的用户名和密码必须同时提供".to_string(),
            ));
        }
        if self
            .username
            .as_ref()
            .is_some_and(|username_| username_.len() > 255)
        {
            return Err(StartError::InvalidProxy(
                "SOCKS5 代理用户名超过 255 字节".to_string(),
            ));
        }
        if self
            .password
            .as_ref()
            .is_some_and(|password_| password_.len() > 255)
        {
            return Err(StartError::InvalidProxy(
                "SOCKS5 代理密码超过 255 字节".to_string(),
            ));
        }
        Ok(())
    }
}

/// 启动客户端连接时的可选配置。
///
/// [`crate::start`] 使用默认配置（直连服务器）；需要经 SOCKS5 代理连接时使用
/// [`crate::start_with_options`] 与本类型的 [`StartOptions::socks5`]。
///
/// # Examples
///
/// ```
/// use im_client::{Socks5Proxy, StartOptions};
///
/// let options = StartOptions::new().socks5(Socks5Proxy::new("127.0.0.1", 1080));
/// assert_eq!(options.proxy().map(|proxy| proxy.port), Some(1080));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartOptions {
    /// SOCKS5 代理；`None` 表示直连服务器。
    socks5: Option<Socks5Proxy>,
}

impl StartOptions {
    /// 默认启动配置：不启用代理。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置 SOCKS5 代理。
    pub fn socks5(mut self, proxy: Socks5Proxy) -> Self {
        self.socks5 = Some(proxy);
        self
    }

    /// 当前配置的 SOCKS5 代理。
    pub fn proxy(&self) -> Option<&Socks5Proxy> {
        self.socks5.as_ref()
    }
}

/// 解析 `host:port` / `[IPv6]:port`，返回不带方括号的主机与端口。
pub(crate) fn split_host_port_(text: &str) -> Result<(String, u16), String> {
    let trimmed_ = text.trim();
    if trimmed_.is_empty() {
        return Err("地址不能为空".to_string());
    }
    if trimmed_.chars().any(char::is_whitespace) {
        return Err(format!("地址 {trimmed_:?} 不能包含空白字符"));
    }
    let (host_, port_text_) = if let Some(rest_) = trimmed_.strip_prefix('[') {
        let Some((host_, after_)) = rest_.split_once(']') else {
            return Err(format!("地址 {trimmed_:?} 缺少 IPv6 地址的 `]`"));
        };
        let Some(port_text_) = after_.strip_prefix(':') else {
            return Err(format!("地址 {trimmed_:?} 缺少端口，应形如 [ipv6]:port"));
        };
        (host_.to_string(), port_text_)
    } else {
        let Some((host_, port_text_)) = trimmed_.rsplit_once(':') else {
            return Err(format!("地址 {trimmed_:?} 缺少端口，应形如 host:port"));
        };
        if host_.contains(':') {
            return Err(format!("IPv6 地址 {trimmed_:?} 必须用方括号包起来"));
        }
        (host_.to_string(), port_text_)
    };
    if host_.is_empty() {
        return Err(format!("地址 {trimmed_:?} 的主机部分无效"));
    }
    let port_ = match port_text_.parse::<u16>() {
        Ok(0) | Err(_) => {
            return Err(format!("地址 {trimmed_:?} 的端口无效，应为 1–65535"));
        }
        Ok(port_) => port_,
    };
    Ok((host_, port_))
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试 SOCKS5 代理文本解析支持常见地址、URL 前缀与用户名密码。
    /// Test that SOCKS5 proxy text parsing supports common addresses, URL prefixes and credentials.
    ///
    /// - 手段：把多种合法与非法代理文本交给 `Socks5Proxy::parse`，检查解析结果与错误。
    /// - 判断：合法文本得到正确 host/port/凭据，空文本得到 `None`，非法文本得到
    ///   `StartError::InvalidProxy`。
    ///
    /// - Means: feed valid and invalid proxy texts to `Socks5Proxy::parse` and inspect the result.
    /// - Verdict: valid forms yield the expected host/port/credentials, empty text yields
    ///   `None`, and invalid forms yield `StartError::InvalidProxy`.
    #[test]
    fn parse_socks5_proxy_accepts_and_rejects_() {
        let plain_ = Socks5Proxy::parse("127.0.0.1:1080")
            .expect("合法代理应解析成功")
            .expect("非空代理应返回 Some");
        assert_eq!(plain_.host, "127.0.0.1");
        assert_eq!(plain_.port, 1080);
        assert_eq!(plain_.username, None);
        assert_eq!(plain_.password, None);

        let url_ = Socks5Proxy::parse("socks5h://alice:secret@[::1]:1081")
            .expect("合法 URL 应解析成功")
            .expect("非空代理应返回 Some");
        assert_eq!(url_.host, "::1");
        assert_eq!(url_.port, 1081);
        assert_eq!(url_.username.as_deref(), Some("alice"));
        assert_eq!(url_.password.as_deref(), Some("secret"));

        assert!(
            Socks5Proxy::parse("   ")
                .expect("空白应视为不使用代理")
                .is_none()
        );

        for invalid_ in [
            "127.0.0.1",
            "127.0.0.1:0",
            "127.0.0.1:1080 extra",
            "alice@127.0.0.1:1080",
            "alice:@127.0.0.1:1080",
            "@127.0.0.1:1080",
            "::1:1080",
            "socks5://:1080",
        ] {
            let error_ = Socks5Proxy::parse(invalid_).expect_err("非法代理应被拒绝");
            assert!(
                matches!(error_, StartError::InvalidProxy(_)),
                "非法代理应返回 InvalidProxy：{invalid_:?} -> {error_:?}"
            );
        }
    }

    /// 测试主机端口拆分拒绝缺少端口、非法端口与裸 IPv6 地址。
    /// Test that host/port splitting rejects missing ports, invalid ports and bare IPv6 addresses.
    ///
    /// - 手段：向 `split_host_port_` 输入合法与非法地址。
    /// - 判断：合法地址得到去括号的主机和端口，非法地址返回错误信息。
    ///
    /// - Means: feed valid and invalid addresses to `split_host_port_`.
    /// - Verdict: valid addresses yield an unbracketed host and port; invalid ones return an error.
    #[test]
    fn split_host_port_accepts_and_rejects_() {
        assert_eq!(
            split_host_port_("example.com:7777").expect("合法地址应解析"),
            ("example.com".to_string(), 7777)
        );
        assert_eq!(
            split_host_port_("[::1]:7777").expect("合法 IPv6 地址应解析"),
            ("::1".to_string(), 7777)
        );
        for invalid_ in ["", "example.com", ":7777", "example.com:0", "::1:7777"] {
            assert!(
                split_host_port_(invalid_).is_err(),
                "非法地址应被拒绝：{invalid_:?}"
            );
        }
    }
}
