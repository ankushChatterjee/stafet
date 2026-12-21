use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Invalid;

/// What went wrong, for a caller to branch on. Each has one HTTP status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Invalid,
    Unauthenticated,
    Forbidden,
    NotFound,
    Conflict,
    /// The attempt token's claim has ended, or its epoch is old.
    StaleClaim,
    /// The runner session was ended; open a new one.
    SessionEnded,
    /// The task is not in a state this change applies to.
    WrongState,
    AlreadyClaimed,
    /// The same `Idempotency-Key` came with a different body.
    IdempotencyMismatch,
    TooLarge,
    /// Try again after `Retry-After`.
    Busy,
    /// The server cannot reach its database. Whether a write took is unknown:
    /// try again with the same `Idempotency-Key`.
    Unavailable,
    Internal,
    /// A code this crate does not know yet: a newer server's.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    pub fn status(self) -> u16 {
        match self {
            Self::Invalid => 400,
            Self::Unauthenticated => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Conflict
            | Self::StaleClaim
            | Self::SessionEnded
            | Self::WrongState
            | Self::AlreadyClaimed
            | Self::IdempotencyMismatch => 409,
            Self::TooLarge => 413,
            Self::Busy => 429,
            Self::Unavailable => 503,
            Self::Internal | Self::Unknown => 500,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::Unauthenticated => "unauthenticated",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::StaleClaim => "stale_claim",
            Self::SessionEnded => "session_ended",
            Self::WrongState => "wrong_state",
            Self::AlreadyClaimed => "already_claimed",
            Self::IdempotencyMismatch => "idempotency_mismatch",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An error as the API answers it, inside [`ErrorBody`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{code}: {message}")]
pub struct ApiError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl ApiError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            data: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_data(mut self, data: serde_json::Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn status(&self) -> u16 {
        self.code.status()
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Invalid, message)
    }

    /// Also what a caller gets for something it may not read.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }
}

impl From<Invalid> for ApiError {
    fn from(e: Invalid) -> Self {
        Self::invalid(e.0)
    }
}

/// The body of every error response: `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: ApiError,
}

impl From<ApiError> for ErrorBody {
    fn from(error: ApiError) -> Self {
        Self { error }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_and_status() {
        let e = ApiError::new(ErrorCode::StaleClaim, "claim ended");
        let j = serde_json::to_value(ErrorBody::from(e.clone())).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"error": {"code": "stale_claim", "message": "claim ended"}})
        );
        assert_eq!(e.status(), 409);
        assert_eq!(ErrorCode::Busy.status(), 429);
        let newer: ErrorBody =
            serde_json::from_str(r#"{"error":{"code":"teapot","message":"x","extra":1}}"#).unwrap();
        assert_eq!(newer.error.code, ErrorCode::Unknown);
    }
}
