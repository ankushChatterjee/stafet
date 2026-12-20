//! Where a client's bearer token comes from. Each kind of proof the server
//! accepts (`docs/08_identity.md`) is one implementation.

mod key;
mod refresh;
mod workload;

use std::{
    fmt,
    future::Future,
    pin::Pin,
    time::{Duration, Instant},
};

use stafet_proto::api::{Redacted, identity::TokenResponse};

use crate::{Client, error::Result};

pub use key::{AUTH_DOMAIN, KeyCredential};
pub use refresh::RefreshLogin;
pub use workload::{WorkloadSource, WorkloadToken};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Gives the token for the next request. `anon` reaches the same server
/// with no credential, for `/auth` calls.
pub trait Credential: Send + Sync + fmt::Debug {
    fn token<'a>(&'a self, anon: &'a Client) -> BoxFuture<'a, Result<Redacted>>;

    /// The server answered 401 to `token`. Answers whether a fresh one may
    /// be had, in which case the request is tried once more.
    fn refused(&self, _token: &Redacted) -> bool {
        false
    }
}

/// A token given as is: an attempt token, an API key, `STAFET_TOKEN`.
#[derive(Clone)]
pub struct StaticToken(Redacted);

impl StaticToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(Redacted::new(token))
    }
}

impl From<Redacted> for StaticToken {
    fn from(t: Redacted) -> Self {
        Self(t)
    }
}

impl fmt::Debug for StaticToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StaticToken(..)")
    }
}

impl Credential for StaticToken {
    fn token<'a>(&'a self, _: &'a Client) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
}

/// An access token got by exchanging a proof, kept until shortly before it
/// runs out. The lock makes concurrent callers share one exchange.
#[derive(Default)]
pub(crate) struct TokenCache {
    slot: tokio::sync::Mutex<Option<Held>>,
}

struct Held {
    token: Redacted,
    renew_at: Instant,
}

impl TokenCache {
    pub(crate) async fn get<F, Fut>(&self, exchange: F) -> Result<Redacted>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<TokenResponse>>,
    {
        let mut slot = self.slot.lock().await;
        if let Some(h) = slot.as_ref().filter(|h| Instant::now() < h.renew_at) {
            return Ok(h.token.clone());
        }
        let r = exchange().await?;
        *slot = Some(Held {
            token: r.access_token.clone(),
            renew_at: Instant::now() + renew_after(r.expires_in),
        });
        Ok(r.access_token)
    }

    /// Drops `token` if it is the one held.
    pub(crate) fn forget(&self, token: &Redacted) -> bool {
        if let Ok(mut slot) = self.slot.try_lock()
            && slot.as_ref().is_some_and(|h| &h.token == token)
        {
            *slot = None;
        }
        true
    }
}

/// When to fetch a new token for one that lives `secs`: a fifth of its
/// life early, at least 30 seconds, never past half of it.
pub(crate) fn renew_after(secs: u64) -> Duration {
    let margin = (secs / 5).max(30).min(secs / 2);
    Duration::from_secs(secs - margin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renews_early() {
        assert_eq!(renew_after(900), Duration::from_secs(720));
        assert_eq!(renew_after(300), Duration::from_secs(240));
        assert_eq!(renew_after(60), Duration::from_secs(30));
        assert_eq!(renew_after(10), Duration::from_secs(5));
        assert_eq!(renew_after(0), Duration::ZERO);
    }

    #[test]
    fn debug_hides_the_token() {
        assert!(!format!("{:?}", StaticToken::new("stf_a_secret")).contains("secret"));
    }
}
