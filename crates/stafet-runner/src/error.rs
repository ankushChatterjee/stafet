//! What a runner step can fail with. Each becomes the text of a settled
//! task, so it says what failed in words a person can act on.

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("config: {0}")]
    Config(String),
    #[error("package: {0}")]
    Package(String),
    #[error("workspace: {0}")]
    Workspace(String),
    #[error("isolation: {0}")]
    Isolation(String),
    #[error("secret {name}: {why}")]
    Secret { name: String, why: String },
    #[error("start: {0}")]
    Start(String),
    #[error(transparent)]
    Board(#[from] stafet_client::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    pub(crate) fn config(m: impl Into<String>) -> Self {
        Self::Config(m.into())
    }

    pub(crate) fn secret(name: &str, why: impl Into<String>) -> Self {
        Self::Secret {
            name: name.into(),
            why: why.into(),
        }
    }
}
