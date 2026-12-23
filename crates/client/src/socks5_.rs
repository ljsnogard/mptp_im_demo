//! SOCKS5 客户端握手：通过代理建立到 `im_server` 的 TCP 连接。
//!
//! 只实现 CONNECT 命令，支持无认证与用户名密码认证（RFC 1928 / RFC 1929）。
//! 目标主机为域名时作为 ATYP=0x03 发送给代理，由代理完成 DNS 解析。

use std::net::{Ipv4Addr, Ipv6Addr};

use compio::{
    BufResult,
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use crate::proxy_::{Socks5Proxy, split_host_port_};

/// 通过 SOCKS5 代理连接目标服务器，返回已完成代理握手的 TCP 流。
pub(crate) async fn connect_through_socks5_(
    server_: &str,
    proxy_: &Socks5Proxy,
) -> Result<TcpStream, String> {
    let (target_host_, target_port_) =
        split_host_port_(server_).map_err(|detail_| format!("解析服务器地址失败：{detail_}"))?;
    let mut stream_ = TcpStream::connect((proxy_.host.as_str(), proxy_.port))
        .await
        .map_err(|error_| {
            format!(
                "连接 SOCKS5 代理 {}:{} 失败：{error_}",
                proxy_.host, proxy_.port
            )
        })?;
    handshake_(&mut stream_, &target_host_, target_port_, proxy_).await?;
    Ok(stream_)
}

/// 完成 SOCKS5 方法协商、可选认证与 CONNECT 请求。
async fn handshake_(
    stream_: &mut TcpStream,
    target_host_: &str,
    target_port_: u16,
    proxy_: &Socks5Proxy,
) -> Result<(), String> {
    let mut methods_ = vec![0x00u8];
    if proxy_.username.is_some() {
        methods_.push(0x02u8);
    }
    let mut greeting_ = Vec::with_capacity(2 + methods_.len());
    greeting_.push(0x05u8);
    greeting_.push(methods_.len() as u8);
    greeting_.extend_from_slice(&methods_);
    write_all_(stream_, &greeting_, "发送 SOCKS5 认证方式").await?;

    let method_reply_ = read_exact_::<2>(stream_, "读取 SOCKS5 认证方式回复").await?;
    if method_reply_[0] != 0x05u8 {
        return Err(format!(
            "SOCKS5 代理返回了不支持的版本 0x{:02x}",
            method_reply_[0]
        ));
    }
    match method_reply_[1] {
        0x00u8 => {}
        0x02u8 => {
            let (Some(username_), Some(password_)) =
                (proxy_.username.as_deref(), proxy_.password.as_deref())
            else {
                return Err("SOCKS5 代理要求用户名密码认证，但未配置代理凭据".to_string());
            };
            if username_.len() > 255 || password_.len() > 255 {
                return Err("SOCKS5 代理用户名或密码超过 255 字节".to_string());
            }
            let mut auth_ = Vec::with_capacity(3 + username_.len() + password_.len());
            auth_.push(0x01u8);
            auth_.push(username_.len() as u8);
            auth_.extend_from_slice(username_.as_bytes());
            auth_.push(password_.len() as u8);
            auth_.extend_from_slice(password_.as_bytes());
            write_all_(stream_, &auth_, "发送 SOCKS5 用户名密码认证").await?;
            let auth_reply_ = read_exact_::<2>(stream_, "读取 SOCKS5 用户名密码认证结果").await?;
            if auth_reply_[0] != 0x01u8 {
                return Err(format!(
                    "SOCKS5 代理返回了不支持的用户名密码认证版本 0x{:02x}",
                    auth_reply_[0]
                ));
            }
            if auth_reply_[1] != 0x00u8 {
                return Err(format!(
                    "SOCKS5 用户名密码认证失败（状态 0x{:02x}）",
                    auth_reply_[1]
                ));
            }
        }
        0xffu8 => return Err("SOCKS5 代理不接受任何可用的认证方式".to_string()),
        other_ => {
            return Err(format!("SOCKS5 代理选择了不支持的认证方式 0x{other_:02x}"));
        }
    }

    let mut request_ = Vec::with_capacity(7 + target_host_.len());
    request_.extend_from_slice(&[0x05u8, 0x01u8, 0x00u8]);
    encode_target_(&mut request_, target_host_)?;
    request_.extend_from_slice(&target_port_.to_be_bytes());
    write_all_(stream_, &request_, "发送 SOCKS5 CONNECT 请求").await?;

    let reply_ = read_exact_::<4>(stream_, "读取 SOCKS5 CONNECT 回复").await?;
    if reply_[0] != 0x05u8 {
        return Err(format!(
            "SOCKS5 代理连接回复的版本不受支持：0x{:02x}",
            reply_[0]
        ));
    }
    if reply_[1] != 0x00u8 {
        return Err(format!(
            "SOCKS5 代理连接 {target_host_}:{target_port_} 失败：{}",
            reply_message_(reply_[1])
        ));
    }
    match reply_[3] {
        0x01u8 => {
            let _ = read_exact_::<4>(stream_, "读取 SOCKS5 绑定 IPv4 地址").await?;
        }
        0x03u8 => {
            let len_ = read_exact_::<1>(stream_, "读取 SOCKS5 绑定域名长度").await?[0] as usize;
            let _ = read_exact_vec_(stream_, len_, "读取 SOCKS5 绑定域名").await?;
        }
        0x04u8 => {
            let _ = read_exact_::<16>(stream_, "读取 SOCKS5 绑定 IPv6 地址").await?;
        }
        other_ => {
            return Err(format!(
                "SOCKS5 代理连接回复使用了未知地址类型 0x{other_:02x}"
            ));
        }
    }
    let _ = read_exact_::<2>(stream_, "读取 SOCKS5 绑定端口").await?;
    Ok(())
}

/// 把目标主机编码进 SOCKS5 CONNECT 请求的 ATYP/ADDR 部分。
fn encode_target_(request_: &mut Vec<u8>, host_: &str) -> Result<(), String> {
    if let Ok(ipv4_) = host_.parse::<Ipv4Addr>() {
        request_.push(0x01u8);
        request_.extend_from_slice(&ipv4_.octets());
    } else if let Ok(ipv6_) = host_.parse::<Ipv6Addr>() {
        request_.push(0x04u8);
        request_.extend_from_slice(&ipv6_.octets());
    } else {
        let bytes_ = host_.as_bytes();
        if bytes_.is_empty() || bytes_.len() > 255 {
            return Err(format!(
                "SOCKS5 目标主机名长度无效：{} 字节（应为 1–255）",
                bytes_.len()
            ));
        }
        request_.push(0x03u8);
        request_.push(bytes_.len() as u8);
        request_.extend_from_slice(bytes_);
    }
    Ok(())
}

/// SOCKS5 回复状态码的中文说明。
fn reply_message_(code_: u8) -> String {
    match code_ {
        0x01 => "一般性失败".to_string(),
        0x02 => "规则不允许该连接".to_string(),
        0x03 => "网络不可达".to_string(),
        0x04 => "主机不可达".to_string(),
        0x05 => "连接被拒绝".to_string(),
        0x06 => "TTL 过期".to_string(),
        0x07 => "代理不支持 CONNECT 命令".to_string(),
        0x08 => "代理不支持目标地址类型".to_string(),
        other_ => format!("未知错误码 0x{other_:02x}"),
    }
}

/// 读取定长字节并转换为错误文本。
async fn read_exact_<const N: usize>(
    stream_: &mut TcpStream,
    context_: &str,
) -> Result<[u8; N], String> {
    let BufResult(result_, bytes_) = stream_.read_exact([0u8; N]).await;
    result_.map_err(|error_| format!("{context_}失败：{error_}"))?;
    Ok(bytes_)
}

/// 读取变长字节并转换为错误文本。
async fn read_exact_vec_(
    stream_: &mut TcpStream,
    len_: usize,
    context_: &str,
) -> Result<Vec<u8>, String> {
    let BufResult(result_, bytes_) = stream_.read_exact(vec![0u8; len_]).await;
    result_.map_err(|error_| format!("{context_}失败：{error_}"))?;
    Ok(bytes_)
}

/// 写入全部字节并转换为错误文本。
async fn write_all_(stream_: &mut TcpStream, bytes_: &[u8], context_: &str) -> Result<(), String> {
    let BufResult(result_, _) = stream_.write_all(bytes_.to_vec()).await;
    result_.map_err(|error_| format!("{context_}失败：{error_}"))
}

#[cfg(test)]
mod tests_ {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    use super::*;

    /// 测试 SOCKS5 无认证握手：请求编码、回复解析与握手后的流仍然可用。
    /// Test the no-auth SOCKS5 handshake: request encoding, reply parsing and a usable stream.
    ///
    /// - 手段：启动一个本地模拟 SOCKS5 代理线程，接收客户端问候与 CONNECT 请求并回复成功；
    ///   调用 `connect_through_socks5_` 后向流写入一个字节，模拟代理读取并确认。
    /// - 判断：代理收到的域名与端口正确；握手返回成功；写入的字节能被代理读到。
    ///
    /// - Means: start a local mock SOCKS5 proxy that accepts the greeting and CONNECT request and
    ///   replies success; call `connect_through_socks5_`, then write one byte to the stream.
    /// - Verdict: the proxy observes the expected host and port, the handshake succeeds, and the
    ///   proxy receives the written byte.
    #[compio::test]
    async fn no_auth_handshake_() {
        let listener_ = TcpListener::bind("127.0.0.1:0").expect("绑定模拟代理端口");
        let proxy_addr_ = listener_.local_addr().expect("读取模拟代理端口");
        let handle_ = thread::spawn(move || {
            let (mut stream_, _) = listener_.accept().expect("接受客户端连接");
            stream_
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("设置读超时");
            let mut greeting_ = [0u8; 3];
            stream_.read_exact(&mut greeting_).expect("读取问候");
            assert_eq!(greeting_, [0x05, 0x01, 0x00]);
            stream_.write_all(&[0x05, 0x00]).expect("回复无认证");
            let mut header_ = [0u8; 4];
            stream_.read_exact(&mut header_).expect("读取 CONNECT 头");
            assert_eq!(&header_[..3], &[0x05, 0x01, 0x00]);
            assert_eq!(header_[3], 0x03);
            let mut len_ = [0u8; 1];
            stream_.read_exact(&mut len_).expect("读取域名长度");
            let mut host_ = vec![0u8; len_[0] as usize];
            stream_.read_exact(&mut host_).expect("读取域名");
            assert_eq!(host_, b"example.test");
            let mut port_ = [0u8; 2];
            stream_.read_exact(&mut port_).expect("读取端口");
            assert_eq!(u16::from_be_bytes(port_), 7777);
            stream_
                .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x1f, 0x90])
                .expect("回复连接成功");
            let mut byte_ = [0u8; 1];
            stream_
                .read_exact(&mut byte_)
                .expect("读取握手后的应用数据");
            assert_eq!(byte_, [0x42]);
        });

        let proxy_ = Socks5Proxy::new("127.0.0.1", proxy_addr_.port());
        let mut stream_ = connect_through_socks5_("example.test:7777", &proxy_)
            .await
            .expect("SOCKS5 握手应成功");
        let BufResult(result_, _) = stream_.write_all(vec![0x42u8]).await;
        result_.expect("握手后的流应可写");
        handle_.join().expect("模拟代理线程应正常结束");
    }

    /// 测试 SOCKS5 用户名密码认证路径。
    /// Test the SOCKS5 username/password authentication path.
    ///
    /// - 手段：模拟代理要求 0x02 认证，检查客户端发送的用户名密码并回复成功，随后回复 CONNECT 成功。
    /// - 判断：认证消息符合 RFC 1929，握手返回成功。
    ///
    /// - Means: a mock proxy requires method 0x02, checks the RFC 1929 username/password message,
    ///   and then replies success to CONNECT.
    /// - Verdict: the credentials message matches RFC 1929 and the handshake succeeds.
    #[compio::test]
    async fn username_password_handshake_() {
        let listener_ = TcpListener::bind("127.0.0.1:0").expect("绑定模拟代理端口");
        let proxy_addr_ = listener_.local_addr().expect("读取模拟代理端口");
        let handle_ = thread::spawn(move || {
            let (mut stream_, _) = listener_.accept().expect("接受客户端连接");
            stream_
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("设置读超时");
            let mut greeting_ = [0u8; 4];
            stream_.read_exact(&mut greeting_).expect("读取问候");
            assert_eq!(greeting_, [0x05, 0x02, 0x00, 0x02]);
            stream_.write_all(&[0x05, 0x02]).expect("要求用户名密码");
            let mut auth_header_ = [0u8; 2];
            stream_.read_exact(&mut auth_header_).expect("读取认证头");
            assert_eq!(auth_header_, [0x01, 0x05]);
            let mut username_ = [0u8; 5];
            stream_.read_exact(&mut username_).expect("读取用户名");
            assert_eq!(&username_, b"alice");
            let mut pass_len_ = [0u8; 1];
            stream_.read_exact(&mut pass_len_).expect("读取密码长度");
            let mut password_ = vec![0u8; pass_len_[0] as usize];
            stream_.read_exact(&mut password_).expect("读取密码");
            assert_eq!(password_, b"secret");
            stream_.write_all(&[0x01, 0x00]).expect("认证成功");
            let mut request_ = [0u8; 10];
            stream_
                .read_exact(&mut request_)
                .expect("读取 CONNECT 请求");
            assert_eq!(&request_[..4], &[0x05, 0x01, 0x00, 0x01]);
            assert_eq!(&request_[4..8], &[127, 0, 0, 1]);
            assert_eq!(&request_[8..10], &7777u16.to_be_bytes());
            stream_
                .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x1f, 0x90])
                .expect("回复连接成功");
        });

        let proxy_ = Socks5Proxy::new("127.0.0.1", proxy_addr_.port()).with_auth("alice", "secret");
        let _stream_ = connect_through_socks5_("127.0.0.1:7777", &proxy_)
            .await
            .expect("带用户名密码的 SOCKS5 握手应成功");
        handle_.join().expect("模拟代理线程应正常结束");
    }

    /// 测试目标编码对 IPv4、IPv6 与域名使用不同的 ATYP。
    /// Test that target encoding uses the right ATYP for IPv4, IPv6 and domain names.
    ///
    /// - 手段：把三种目标主机编码进请求缓冲区。
    /// - 判断：IPv4 使用 0x01 + 4 字节，IPv6 使用 0x04 + 16 字节，域名使用 0x03 + 长度 + 文本；
    ///   超长域名返回错误。
    ///
    /// - Means: encode three target hosts into request buffers.
    /// - Verdict: IPv4 uses 0x01 + 4 bytes, IPv6 uses 0x04 + 16 bytes, domain uses 0x03 + length
    ///   + text, and an overlong domain returns an error.
    #[test]
    fn encode_target_uses_expected_atyp_() {
        let mut request_ = Vec::new();
        encode_target_(&mut request_, "127.0.0.1").expect("IPv4 应编码成功");
        assert_eq!(request_, [0x01, 127, 0, 0, 1]);

        let mut request_ = Vec::new();
        encode_target_(&mut request_, "::1").expect("IPv6 应编码成功");
        assert_eq!(request_[0], 0x04);
        assert_eq!(&request_[1..17], &Ipv6Addr::LOCALHOST.octets());

        let mut request_ = Vec::new();
        encode_target_(&mut request_, "example.com").expect("域名应编码成功");
        assert_eq!(&request_[..2], &[0x03, 11]);
        assert_eq!(&request_[2..], b"example.com");

        let mut request_ = Vec::new();
        let long_host_ = "a".repeat(256);
        assert!(encode_target_(&mut request_, &long_host_).is_err());
    }
}
