//! A person's stored login: an access token and a rotating refresh token.
//!
//! Using a refresh token twice revokes the whole login, so exactly one
//! refresh may be in flight for a profile, across threads and processes.
//! Threads queue on a mutex; processes on the profile's file lock. Whoever
//! gets the lock reads the profile again and uses what another refresh
//! left, if it is fresh, before refreshing itself.

use std::{
    fmt,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use stafet_proto::{
    ErrorCode,
    api::{Redacted, identity::TokenRequest},
};

use super::{BoxFuture, Credential, renew_after};
use crate::{
    Client,
    error::{Error, Result},
    profile::{Profile, Profiles},
};

#[derive(Clone)]
pub struct RefreshLogin {
    inner: Arc<Inner>,
}

struct Inner {
    profiles: Profiles,
    name: String,
    state: tokio::sync::Mutex<State>,
}

#[derive(Default)]
struct State {
    held: Option<(Redacted, Instant)>,
    /// A token the server refused; never adopted from the file again.
    refused: Option<Redacted>,
}

impl RefreshLogin {
    pub fn new(profiles: Profiles, name: impl Into<String>) -> Self {
        Self {
            inner: Arc::new(Inner {
                profiles,
                name: name.into(),
                state: tokio::sync::Mutex::default(),
            }),
        }
    }

    async fn fetch(&self, anon: &Client) -> Result<Redacted> {
        let mut st = self.inner.state.lock().await;
        if let Some((t, until)) = &st.held
            && Instant::now() < *until
        {
            return Ok(t.clone());
        }
        // Another process may have refreshed already: no lock needed to look.
        let p = self.load().await?;
        if let Some(t) = fresh(&p, st.refused.as_ref()) {
            return Ok(adopt(&mut st, t));
        }
        let lock = self.lock().await?;
        let p = self.load().await?;
        let t = match fresh(&p, st.refused.as_ref()) {
            Some(t) => t,
            None => self.refresh(anon, p).await?,
        };
        drop(lock);
        Ok(adopt(&mut st, t))
    }

    async fn refresh(&self, anon: &Client, mut p: Profile) -> Result<(Redacted, i64)> {
        let refresh_token = p
            .refresh_token
            .clone()
            .ok_or_else(|| Error::credential("this login cannot be refreshed; sign in again"))?;
        let r = match anon
            .auth()
            .token(&TokenRequest::Refresh { refresh_token })
            .await
        {
            Ok(r) => r,
            Err(e) if e.code() == Some(ErrorCode::Unauthenticated) => {
                return Err(Error::credential("the login has ended; sign in again"));
            }
            Err(e) => return Err(e),
        };
        let expires = now() + i64::try_from(r.expires_in).unwrap_or(i64::MAX / 2);
        p.access_token = Some(r.access_token.clone());
        p.access_expires_at = Some(expires);
        p.principal = Some(r.principal);
        if let Some(rt) = r.refresh_token {
            p.refresh_token = Some(rt);
        }
        let (profiles, name) = (self.inner.profiles.clone(), self.inner.name.clone());
        blocking(move || profiles.save(&name, &p)).await?;
        Ok((r.access_token, expires))
    }

    async fn load(&self) -> Result<Profile> {
        let (profiles, name) = (self.inner.profiles.clone(), self.inner.name.clone());
        blocking(move || profiles.load(&name))
            .await?
            .ok_or_else(|| Error::credential(format!("no profile {:?}; sign in", self.inner.name)))
    }

    async fn lock(&self) -> Result<crate::profile::ProfileLock> {
        let (profiles, name) = (self.inner.profiles.clone(), self.inner.name.clone());
        blocking(move || profiles.lock(&name)).await
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::credential(format!("profile task failed: {e}")))?
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// The stored access token, if it has more than its margin left.
fn fresh(p: &Profile, refused: Option<&Redacted>) -> Option<(Redacted, i64)> {
    let t = p.access_token.clone()?;
    let exp = p.access_expires_at?;
    let left = u64::try_from(exp - now()).ok()?;
    let ok = refused != Some(&t) && left > 30;
    ok.then_some((t, exp))
}

fn adopt(st: &mut State, (t, exp): (Redacted, i64)) -> Redacted {
    let left = u64::try_from(exp - now()).unwrap_or(0);
    st.held = Some((t.clone(), Instant::now() + renew_after(left)));
    t
}

impl fmt::Debug for RefreshLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RefreshLogin({})", self.inner.name)
    }
}

impl Credential for RefreshLogin {
    fn token<'a>(&'a self, anon: &'a Client) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(self.fetch(anon))
    }

    fn refused(&self, token: &Redacted) -> bool {
        if let Ok(mut st) = self.inner.state.try_lock() {
            if st.held.as_ref().is_some_and(|(t, _)| t == token) {
                st.held = None;
            }
            st.refused = Some(token.clone());
        }
        true
    }
}
