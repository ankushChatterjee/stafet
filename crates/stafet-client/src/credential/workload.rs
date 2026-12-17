//! A workload token from the platform (a CI job's OIDC token, a Kubernetes
//! service account token), exchanged for a Stafet token by a trust rule.

use std::{fmt, path::PathBuf, sync::Arc};

use stafet_proto::api::{
    Redacted,
    identity::{TokenRequest, TokenResponse},
};

use super::{BoxFuture, Credential, TokenCache};
use crate::{Client, error::Error, error::Result};

/// Where the platform puts its token. It is read again at every exchange,
/// since platforms rotate it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadSource {
    File(PathBuf),
    /// The name of an environment variable.
    Env(String),
}

impl WorkloadSource {
    fn read(&self) -> Result<Redacted> {
        let raw = match self {
            Self::File(p) => std::fs::read_to_string(p).map_err(|e| {
                Error::credential(format!("workload token file {}: {e}", p.display()))
            })?,
            Self::Env(v) => std::env::var(v)
                .map_err(|_| Error::credential(format!("workload token: {v} is not set")))?,
        };
        let t = raw.trim();
        if t.is_empty() {
            return Err(Error::credential("the workload token is empty"));
        }
        Ok(Redacted::new(t))
    }
}

#[derive(Clone)]
pub struct WorkloadToken {
    source: WorkloadSource,
    cache: Arc<TokenCache>,
}

impl WorkloadToken {
    pub fn new(source: WorkloadSource) -> Self {
        Self {
            source,
            cache: Arc::default(),
        }
    }

    async fn exchange(&self, anon: &Client) -> Result<TokenResponse> {
        let token = self.source.read()?;
        anon.auth().token(&TokenRequest::Workload { token }).await
    }
}

impl fmt::Debug for WorkloadToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WorkloadToken({:?})", self.source)
    }
}

impl Credential for WorkloadToken {
    fn token<'a>(&'a self, anon: &'a Client) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(self.cache.get(|| self.exchange(anon)))
    }

    fn refused(&self, token: &Redacted) -> bool {
        self.cache.forget(token)
    }
}
