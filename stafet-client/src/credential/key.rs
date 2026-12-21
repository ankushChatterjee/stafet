//! Signing in with an ML-DSA-65 key over a fresh challenge: how a service account,
//! and an agent with a key of its own, get a token.

use std::{fmt, sync::Arc};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use stafet_crypto::mldsa::{Payload, SigningKey};
use stafet_proto::{
    Principal,
    api::{Redacted, identity::TokenRequest},
};
use tokio::sync::OnceCell;

use super::{BoxFuture, Credential, TokenCache};
use crate::{Client, error::Error, error::Result};

pub use stafet_proto::api::identity::AUTH_DOMAIN;

/// A principal and its key. The audience signed is the URL the server
/// gives at `/.well-known/stafet`, so a signature for one server is no
/// use at another.
#[derive(Clone)]
pub struct KeyCredential {
    inner: Arc<Inner>,
}

struct Inner {
    principal: Principal,
    key: SigningKey,
    audience: OnceCell<String>,
    cache: TokenCache,
}

impl KeyCredential {
    pub fn new(principal: Principal, key: SigningKey) -> Self {
        Self {
            inner: Arc::new(Inner {
                principal,
                key,
                audience: OnceCell::new(),
                cache: TokenCache::default(),
            }),
        }
    }

    pub fn principal(&self) -> &Principal {
        &self.inner.principal
    }

    pub fn key(&self) -> &SigningKey {
        &self.inner.key
    }

    /// The server's own URL, fetched once.
    pub async fn audience(&self, anon: &Client) -> Result<String> {
        self.inner
            .audience
            .get_or_try_init(|| async { Ok(anon.meta().well_known().await?.url) })
            .await
            .cloned()
    }

    /// Signs `domain` and `fields` with this key, base64url.
    pub fn sign(&self, domain: &str, fields: &[&str]) -> Result<String> {
        let payload = Payload::of(domain, fields)
            .map_err(|e| Error::credential(format!("cannot sign: {e}")))?;
        let sig = self
            .inner
            .key
            .sign(&payload)
            .map_err(|e| Error::credential(format!("cannot sign: {e}")))?;
        Ok(URL_SAFE_NO_PAD.encode(sig))
    }

    async fn exchange(&self, anon: &Client) -> Result<stafet_proto::api::identity::TokenResponse> {
        let audience = self.audience(anon).await?;
        let principal = self.inner.principal.to_string();
        let nonce = anon
            .auth()
            .challenge(Some(&self.inner.principal))
            .await?
            .nonce;
        let signature = self.sign(AUTH_DOMAIN, &[&audience, &principal, &nonce])?;
        anon.auth()
            .token(&TokenRequest::Key {
                principal: self.inner.principal.clone(),
                nonce,
                signature,
            })
            .await
    }
}

impl fmt::Debug for KeyCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyCredential({})", self.inner.principal)
    }
}

impl Credential for KeyCredential {
    fn token<'a>(&'a self, anon: &'a Client) -> BoxFuture<'a, Result<Redacted>> {
        Box::pin(self.inner.cache.get(|| self.exchange(anon)))
    }

    fn refused(&self, token: &Redacted) -> bool {
        self.inner.cache.forget(token)
    }
}
