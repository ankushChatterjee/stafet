//! What a call can fail with. A server's answer keeps its code, message,
//! hint and data, so a caller branches on `code` as the protocol says.

use std::time::Duration;

use stafet_proto::{ApiError, ErrorCode};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The server answered with an error.
    #[error("{status} {error}")]
    Api {
        status: u16,
        error: ApiError,
        /// From `Retry-After`, when the server sent one.
        retry_after: Option<Duration>,
    },
    /// The request did not get an answer: no connection, a reset, a timeout.
    #[error("could not reach the server: {0}")]
    Transport(String),
    /// The credential store beside the board did not answer, or not yet.
    #[error("the credential store is not available: {0}")]
    Store(String),
    /// The answer was not what the protocol says it is.
    #[error("unexpected answer ({status}): {message}")]
    Decode { status: u16, message: String },
    /// Something about how the client was set up.
    #[error("{0}")]
    Config(String),
    /// A credential could not produce a token. Never holds the token.
    #[error("credential: {0}")]
    Credential(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    pub(crate) fn config(m: impl Into<String>) -> Self {
        Self::Config(m.into())
    }

    pub(crate) fn credential(m: impl Into<String>) -> Self {
        Self::Credential(m.into())
    }

    /// The server's error, if it answered with one.
    pub fn api(&self) -> Option<&ApiError> {
        match self {
            Self::Api { error, .. } => Some(error),
            _ => None,
        }
    }

    /// The server's code, if it answered with one.
    pub fn code(&self) -> Option<ErrorCode> {
        self.api().map(|e| e.code)
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Api { status, .. } | Self::Decode { status, .. } => Some(*status),
            _ => None,
        }
    }

    /// Worth trying again later: no answer, `busy`, or a server-side fault.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Transport(_) | Self::Store(_) => true,
            Self::Api { status, .. } => retryable_status(*status),
            _ => false,
        }
    }
}

pub(crate) fn retryable_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

/// Text that never carries a URL's query or a header, so no token leaks
/// into an error message.
pub(crate) fn transport(e: &reqwest::Error) -> Error {
    let what = if e.is_connect() {
        "connection failed"
    } else if e.is_timeout() {
        "timed out"
    } else if e.is_body() || e.is_decode() {
        "the answer broke off"
    } else {
        "request failed"
    };
    let mut msg = what.to_owned();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        msg.push_str(": ");
        msg.push_str(&s.to_string());
        src = s.source();
    }
    Error::Transport(msg)
}
