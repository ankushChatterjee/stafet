//! A client from the environment: `STAFET_URL`, `STAFET_TOKEN`,
//! `STAFET_PROFILE`, and the stored login.

use std::sync::Arc;

use crate::{
    Client,
    credential::{Credential, KeyCredential, RefreshLogin, StaticToken},
    error::{Error, Result},
    profile::Profiles,
};

pub const URL: &str = "STAFET_URL";
pub const TOKEN: &str = "STAFET_TOKEN";
pub const PROFILE: &str = "STAFET_PROFILE";
pub const DEFAULT_PROFILE: &str = "default";

impl Client {
    /// `STAFET_TOKEN` with `STAFET_URL` when the token is set, as in an
    /// agent's run; otherwise the stored login named by `STAFET_PROFILE`.
    pub fn from_env() -> Result<Client> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        if let Some(token) = var(TOKEN) {
            let url = var(URL)
                .ok_or_else(|| Error::config("STAFET_TOKEN is set but STAFET_URL is not"))?;
            return Client::builder(url)
                .credential(StaticToken::new(token))
                .build();
        }
        let name = var(PROFILE).unwrap_or_else(|| DEFAULT_PROFILE.into());
        Self::from_profile(Profiles::default_location()?, &name, var(URL))
    }

    /// The stored login `name`. A `url` given must be the one it is for.
    pub fn from_profile(profiles: Profiles, name: &str, url: Option<String>) -> Result<Client> {
        let p = profiles
            .load(name)?
            .ok_or_else(|| Error::config(format!("not signed in (no profile {name:?})")))?;
        if let Some(u) = &url
            && u.trim_end_matches('/') != p.url.trim_end_matches('/')
        {
            return Err(Error::config(format!(
                "profile {name:?} is for {}, not {u}",
                p.url
            )));
        }
        let cred: Arc<dyn Credential> =
            match (&p.key_file, &p.principal, &p.refresh_token, &p.access_token) {
                (Some(file), Some(principal), _, _) => {
                    let text = std::fs::read_to_string(file)
                        .map_err(|e| Error::config(format!("key file {}: {e}", file.display())))?;
                    let key = stafet_crypto::mldsa::SigningKey::from_stored(text.trim())
                        .map_err(|e| Error::config(format!("key file {}: {e}", file.display())))?;
                    Arc::new(KeyCredential::new(principal.clone(), key))
                }
                (_, _, Some(_), _) => Arc::new(RefreshLogin::new(profiles, name)),
                (_, _, None, Some(t)) => Arc::new(StaticToken::from(t.clone())),
                _ => return Err(Error::config(format!("profile {name:?} holds no token"))),
            };
        Client::builder(p.url).shared_credential(cred).build()
    }
}
