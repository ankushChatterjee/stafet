use std::fmt;

/// Input that failed validation. The message says what is wrong with it, in
/// words a caller can act on; it becomes a 400 `invalid`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(pub String);

impl Invalid {
    pub fn new(msg: impl fmt::Display) -> Self {
        Self(msg.to_string())
    }
}
