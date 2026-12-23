//! 认证辅助：会话 token、会话内存缓存与 Argon2id 密码哈希。
//!
//! 数据库只保存用户名、密码哈希（PHC 字符串）与会话 token 的 SHA-256 哈希；明文密码
//! 与明文 token 不落盘。验证中间件只查内存缓存（`SessionCache`），缓存由数据库 actor
//! 在注册/登录/注销成功后同步更新，服务端启动时从数据库重建。
//!
//! # `auth`: session tokens, session cache and Argon2id password hashing
//!
//! The database only stores usernames, Argon2id password hashes and SHA-256 hashes of
//! opaque session tokens. The auth middleware verifies against an in-memory session cache
//! kept in sync by the database actor.

use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use mptp_serving::AuthIdentity;

use crate::error::ImServerError;

/// 会话 token 的随机字节数。
const K_TOKEN_BYTES: usize = 32usize;

/// Argon2id 盐的随机字节数。
const K_SALT_BYTES: usize = 16usize;

/// 当前 Unix 毫秒时间戳；系统时钟早于 Epoch 时退化为 0。
pub(crate) fn unix_ms_() -> u64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration_) => u64::try_from(duration_.as_millis()).unwrap_or(u64::MAX),
        Err(_) => 0u64,
    }
}

/// 把字节转成小写十六进制字符串。
fn hex_encode_(bytes_: &[u8]) -> String {
    const K_HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out_ = String::with_capacity(bytes_.len() * 2usize);
    for byte_ in bytes_ {
        out_.push(K_HEX[(byte_ >> 4) as usize] as char);
        out_.push(K_HEX[(byte_ & 0x0f) as usize] as char);
    }
    out_
}

/// 生成一个不透明的会话 token（32 字节随机数的十六进制表示）。
pub(crate) fn generate_token_() -> String {
    let mut bytes_ = [0u8; K_TOKEN_BYTES];
    use rand::RngCore;
    rand::rng().fill_bytes(&mut bytes_);
    hex_encode_(&bytes_)
}

/// 计算会话 token 的存储哈希（SHA-256 十六进制）。
pub(crate) fn hash_token_(token_: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest_ = Sha256::digest(token_.as_bytes());
    hex_encode_(&digest_)
}

/// 用 Argon2id 哈希密码，返回 PHC 字符串。阻塞操作，调用方应放到阻塞线程池执行。
pub(crate) fn hash_password_(password_: &str) -> Result<String, String> {
    let mut salt_bytes_ = [0u8; K_SALT_BYTES];
    use rand::RngCore;
    rand::rng().fill_bytes(&mut salt_bytes_);
    let salt_ = SaltString::encode_b64(&salt_bytes_).map_err(|err_| err_.to_string())?;
    let hash_ = Argon2::default()
        .hash_password(password_.as_bytes(), &salt_)
        .map_err(|err_| err_.to_string())?;
    Ok(hash_.to_string())
}

/// 校验密码是否匹配 PHC 哈希。阻塞操作，调用方应放到阻塞线程池执行。
pub(crate) fn verify_password_(password_: &str, password_hash_: &str) -> bool {
    let Ok(parsed_) = PasswordHash::new(password_hash_) else {
        return false;
    };
    Argon2::default()
        .verify_password(password_.as_bytes(), &parsed_)
        .is_ok()
}

/// 一条会话的缓存项。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SessionEntry {
    /// 会话所属用户。
    pub(crate) user_id_: u64,

    /// 过期时间（Unix 毫秒）。
    pub(crate) expires_at_ms_: u64,
}

/// 会话 token 哈希 → 会话项的缓存。
#[derive(Clone, Debug, Default)]
pub(crate) struct SessionCache {
    /// 以 token 哈希（十六进制）为键。
    entries_: HashMap<String, SessionEntry>,
}

impl SessionCache {
    /// 构造空缓存。
    pub(crate) fn new_() -> Self {
        SessionCache::default()
    }

    /// 插入一条会话（不检查过期；调用方负责只插入有效会话）。
    pub(crate) fn insert_(&mut self, token_hash_: String, user_id_: u64, expires_at_ms_: u64) {
        self.entries_.insert(
            token_hash_,
            SessionEntry {
                user_id_: user_id_,
                expires_at_ms_: expires_at_ms_,
            },
        );
    }

    /// 以当前时间校验 token 哈希；有效返回用户标识，过期/不存在返回 `None`。
    pub(crate) fn verify_(&self, token_hash_: &str, now_ms_: u64) -> Option<u64> {
        let entry_ = self.entries_.get(token_hash_)?;
        if entry_.expires_at_ms_ <= now_ms_ {
            return None;
        }
        Some(entry_.user_id_)
    }

    /// 删除某用户的全部会话，返回被删除的 token 哈希。
    pub(crate) fn remove_user_(&mut self, user_id_: u64) -> Vec<String> {
        let keys_: Vec<String> = self
            .entries_
            .iter()
            .filter(|(_, entry_)| entry_.user_id_ == user_id_)
            .map(|(key_, _)| key_.clone())
            .collect();
        for key_ in &keys_ {
            self.entries_.remove(key_);
        }
        keys_
    }

    /// 当前缓存的会话数量（测试使用）。
    #[cfg(test)]
    pub(crate) fn len_(&self) -> usize {
        self.entries_.len()
    }
}

/// 从 `AuthIdentity` 的主体字节解析用户标识（十进制 ASCII）。
pub(crate) fn user_id_from_identity_(identity_: &AuthIdentity) -> Option<u64> {
    core::str::from_utf8(identity_.subject())
        .ok()?
        .parse::<u64>()
        .ok()
}

/// 构造一个 `AuthIdentity`：主体为十进制用户标识，并授予 `user` scope。
pub(crate) fn identity_for_user_(user_id_: u64) -> AuthIdentity {
    AuthIdentity::new(user_id_.to_string().as_bytes(), ["user"])
}

/// 把阻塞的哈希/校验任务丢给 `abs_art` 的阻塞线程池，并等待结果。
pub(crate) async fn spawn_blocking_<F, T>(f_: F) -> Result<T, ImServerError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let runtime_ = abs_art_facade::default_rt_();
    let handle_ = abs_art_facade::TrSpawnBlocking::spawn_blocking(&runtime_, f_);
    handle_
        .await
        .map_err(|err_| ImServerError::hash_(err_.to_string()))
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试 Argon2id 哈希可以校验正确密码并拒绝错误密码。
    /// Test that an Argon2id hash verifies the right password and rejects a wrong one.
    ///
    /// - 手段：对固定密码执行 `hash_password_`，再用正确与错误密码调用 `verify_password_`。
    /// - 判断：正确密码返回 `true`，错误密码返回 `false`；哈希字符串不含明文密码。
    ///
    /// - Means: hash a fixed password, then verify with the correct and a wrong password.
    /// - Verdict: the right password returns `true`, the wrong one `false`, and the PHC
    ///   string does not contain the plaintext password.
    #[test]
    fn argon2_hash_roundtrip_() {
        let hash_ = hash_password_("correct horse battery staple").expect("哈希应成功");
        assert!(verify_password_("correct horse battery staple", &hash_));
        assert!(!verify_password_("wrong password", &hash_));
        assert!(!hash_.contains("correct horse"));
    }

    /// 测试会话缓存按过期时间与用户删除工作。
    /// Test that the session cache honors expiry and per-user removal.
    ///
    /// - 手段：插入两条会话，分别以未过期/已过期时间验证，再调用 `remove_user_`。
    /// - 判断：未过期返回用户，过期返回 None；删除后该用户的会话不可再验证。
    ///
    /// - Means: insert sessions, verify with before/after expiry times, then remove a user.
    /// - Verdict: valid sessions resolve, expired ones do not, and removal drops all of the
    ///   user's sessions.
    #[test]
    fn session_cache_expiry_and_removal_() {
        let mut cache_ = SessionCache::new_();
        cache_.insert_("a".to_string(), 1u64, 1000u64);
        cache_.insert_("b".to_string(), 2u64, 1000u64);
        assert_eq!(cache_.verify_("a", 999u64), Some(1u64));
        assert_eq!(cache_.verify_("a", 1000u64), None);

        let removed_ = cache_.remove_user_(1u64);
        assert_eq!(removed_, vec!["a".to_string()]);
        assert_eq!(cache_.verify_("a", 1u64), None);
        assert_eq!(cache_.verify_("b", 1u64), Some(2u64));
        assert_eq!(cache_.len_(), 1usize);
    }

    /// 测试 token 生成与哈希稳定且不返回明文。
    /// Test that token generation and hashing are stable and never expose the plaintext.
    ///
    /// - 手段：生成两个 token 并计算同一 token 的哈希两次。
    /// - 判断：两个 token 不相等；同一 token 的哈希相等且与 token 不同。
    ///
    /// - Means: generate two tokens and hash one token twice.
    /// - Verdict: tokens differ, the hash is stable, and it is not the token itself.
    #[test]
    fn token_generation_and_hash_() {
        let first_ = generate_token_();
        let second_ = generate_token_();
        assert_ne!(first_, second_);
        assert_eq!(hash_token_(&first_), hash_token_(&first_));
        assert_ne!(hash_token_(&first_), first_);
        assert_eq!(first_.len(), 64usize);
    }
}
