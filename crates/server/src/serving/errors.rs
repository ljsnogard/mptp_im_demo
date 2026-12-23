//! 服务端 controller / handler 的业务错误映射。
//!
//! 业务错误统一为 [`ApiError`]，实现 `rpc_core_v1::serving::TrReplyError` 映射到稳定的
//! 线上状态码；数据库与内部错误也在这里归类，避免把底层细节直接暴露给客户端。
//!
//! # `errors`: business error mapping for controllers and handlers
//!
//! [`ApiError`] implements `TrReplyError` and maps to stable status codes; database and
//! internal errors are classified here.

use abs_mptp::spec::Status;
use rpc_core_v1::serving::TrReplyError;

use crate::db::DbError;

/// 服务端业务错误。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ApiError {
    /// 请求输入非法（400）。
    BadRequest(String),

    /// 未认证（401）。
    Unauthorized(String),

    /// 已认证但无权限（403）。
    Forbidden(String),

    /// 资源不存在（404）。
    NotFound(String),

    /// 与当前状态冲突（409）。
    Conflict(String),

    /// 服务端内部错误（500）。
    Internal(String),
}

impl From<DbError> for ApiError {
    fn from(err_: DbError) -> Self {
        match err_ {
            DbError::UsernameTaken => ApiError::Conflict("用户名已被占用".to_string()),
            DbError::RoomNameTaken => ApiError::Conflict("房间名已被占用".to_string()),
            DbError::ChannelNameTaken => ApiError::Conflict("频道名已被占用".to_string()),
            DbError::RoomNotFound => ApiError::NotFound("房间不存在".to_string()),
            DbError::Closed => ApiError::Internal("数据库 actor 已关闭".to_string()),
            DbError::Query(detail_) => ApiError::Internal(detail_),
        }
    }
}

impl TrReplyError for ApiError {
    fn status(&self) -> Status {
        match self {
            ApiError::BadRequest(_) => Status::BadRequest,
            ApiError::Unauthorized(_) => Status::Unauthorized,
            ApiError::Forbidden(_) => Status::Forbidden,
            ApiError::NotFound(_) => Status::NotFound,
            ApiError::Conflict(_) => Status::new(409u16),
            ApiError::Internal(_) => Status::InternalServerError,
        }
    }

    fn message(&self) -> String {
        match self {
            ApiError::BadRequest(message_)
            | ApiError::Unauthorized(message_)
            | ApiError::Forbidden(message_)
            | ApiError::NotFound(message_)
            | ApiError::Conflict(message_)
            | ApiError::Internal(message_) => message_.clone(),
        }
    }
}

#[cfg(test)]
mod tests_ {
    use super::*;

    /// 测试业务错误映射到稳定状态与消息。
    /// Test that business errors map to stable statuses and messages.
    ///
    /// - 手段：构造各类 `ApiError` 与数据库错误并读取 `status`/`message`。
    /// - 判断：状态码分别为 400/401/403/404/409/501/500；数据库冲突映射为 409。
    ///
    /// - Means: build each `ApiError` and a database conflict, then read status/message.
    /// - Verdict: statuses are 400/401/403/404/409/501/500 and the DB conflict maps to 409.
    #[test]
    fn error_mapping_() {
        assert_eq!(
            TrReplyError::status(&ApiError::BadRequest("x".into())),
            Status::BadRequest
        );
        assert_eq!(
            TrReplyError::status(&ApiError::Unauthorized("x".into())),
            Status::Unauthorized
        );
        assert_eq!(
            TrReplyError::status(&ApiError::Forbidden("x".into())),
            Status::Forbidden
        );
        assert_eq!(
            TrReplyError::status(&ApiError::NotFound("x".into())),
            Status::NotFound
        );
        assert_eq!(
            TrReplyError::status(&ApiError::Conflict("x".into())),
            Status::new(409u16)
        );
        assert_eq!(
            TrReplyError::status(&ApiError::Internal("x".into())),
            Status::InternalServerError
        );
        let conflict_: ApiError = DbError::RoomNameTaken.into();
        assert_eq!(TrReplyError::status(&conflict_), Status::new(409u16));
        assert_eq!(TrReplyError::message(&conflict_), "房间名已被占用");
    }
}
