//! The one error type a handler returns. It renders as docs/02's
//! `{"error": {...}}` and never shows a caller the database's words.

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use stafet_proto::{ApiError, ErrorBody, ErrorCode, Invalid};

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An answer for the caller, or a failure the caller only sees as `internal`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Api(Box<ApiError>),
    /// 429 `busy` with `Retry-After`.
    #[error("busy: {message}")]
    Busy { message: String, retry_after: u32 },
    /// 503 `unavailable` with `Retry-After`: the database is out of reach.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// Logged with the request ID; the caller sees `internal`.
    #[error("internal: {0}")]
    Internal(String),
}

impl Error {
    pub fn api(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Api(Box::new(ApiError::new(code, message)))
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::api(ErrorCode::Invalid, message)
    }
    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self::api(ErrorCode::Unauthenticated, message)
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::api(ErrorCode::Forbidden, message)
    }
    /// Also the answer for something the caller may not read, so that a
    /// caller cannot tell "hidden" from "absent".
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::api(ErrorCode::NotFound, message)
    }
    pub fn conflict(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::api(code, message)
    }
    pub fn too_large(message: impl Into<String>) -> Self {
        Self::api(ErrorCode::TooLarge, message)
    }
    pub fn busy(message: impl Into<String>, retry_after: u32) -> Self {
        Self::Busy {
            message: message.into(),
            retry_after,
        }
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }

    pub fn with_hint(self, hint: impl Into<String>) -> Self {
        match self {
            Self::Api(e) => Self::Api(Box::new(e.with_hint(hint))),
            other => other,
        }
    }

    pub fn with_data(self, data: serde_json::Value) -> Self {
        match self {
            Self::Api(e) => Self::Api(Box::new(e.with_data(data))),
            other => other,
        }
    }

    /// The code a caller would branch on.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Api(e) => e.code,
            Self::Busy { .. } => ErrorCode::Busy,
            Self::Unavailable(_) => ErrorCode::Unavailable,
            Self::Internal(_) => ErrorCode::Internal,
        }
    }
}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        Self::Api(Box::new(e))
    }
}

impl From<Invalid> for Error {
    fn from(e: Invalid) -> Self {
        Self::invalid(e.0)
    }
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        match &e {
            // Contention, not a fault: the caller may simply retry.
            sqlx::Error::PoolTimedOut => Self::busy("the database is busy", 1),
            sqlx::Error::Database(d)
                if matches!(d.code().as_deref(), Some("40001" | "40P01" | "55P03")) =>
            {
                Self::busy("the write conflicted with another; try again", 1)
            }
            _ if unreachable(&e) => Self::Unavailable(e.to_string()),
            _ => Self::Internal(e.to_string()),
        }
    }
}

/// The connection failed or Postgres is stopping, starting or full: an
/// outage that passes, not a fault in the request or the server.
fn unreachable(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::Io(_) | sqlx::Error::PoolClosed => true,
        sqlx::Error::Database(d) => d.code().is_some_and(|c| {
            c.starts_with("08") || matches!(&*c, "57P01" | "57P02" | "57P03" | "53300")
        }),
        _ => false,
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Internal(format!("json: {e}"))
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (api, retry_after) = match self {
            Self::Api(e) => (*e, None),
            Self::Busy {
                message,
                retry_after,
            } => (ApiError::new(ErrorCode::Busy, message), Some(retry_after)),
            Self::Unavailable(detail) => {
                tracing::warn!(%detail, "the database is out of reach");
                (
                    ApiError::new(
                        ErrorCode::Unavailable,
                        "the server cannot reach its database",
                    )
                    .with_hint("try again; a write needs the same Idempotency-Key"),
                    Some(1),
                )
            }
            Self::Internal(detail) => {
                // The detail can hold SQL or a constraint name: log it, never send it.
                tracing::error!(%detail, "internal error");
                (
                    ApiError::new(ErrorCode::Internal, "something went wrong on the server")
                        .with_hint("the server's log has the details, under this request's ID"),
                    None,
                )
            }
        };
        let status =
            StatusCode::from_u16(api.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut res = (status, axum::Json(ErrorBody::from(api))).into_response();
        if let Some(secs) = retry_after {
            res.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        res
    }
}
