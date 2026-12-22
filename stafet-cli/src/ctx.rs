//! What every command gets: how to print, and how to reach the board.

use std::sync::Arc;

use stafet_client::{Client, Profiles, StaticToken, env as cenv};
use stafet_proto::Id;

use crate::{
    fail::{Exit, Fail, Result},
    out::Out,
    state::Claim,
};

pub struct Ctx {
    pub out: Out,
    /// `--profile`, else `STAFET_PROFILE`, else `default`.
    pub profile: String,
    /// `--url`, else `STAFET_URL`.
    pub url: Option<String>,
}

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

impl Ctx {
    pub fn new(json: bool, profile: Option<String>, url: Option<String>) -> Self {
        Self {
            out: Out { json },
            profile: profile
                .or_else(|| var(cenv::PROFILE))
                .unwrap_or_else(|| cenv::DEFAULT_PROFILE.into()),
            url: url.or_else(|| var(cenv::URL)),
        }
    }

    pub fn profiles(&self) -> Result<Profiles> {
        Profiles::default_location().map_err(|e| Fail::misuse(e.to_string()))
    }

    /// Whether `STAFET_TOKEN` says who this is, rather than the login.
    pub fn has_token(&self) -> bool {
        var(cenv::TOKEN).is_some()
    }

    /// `STAFET_TOKEN` when it is set, as in an agent's run; otherwise the
    /// stored login.
    pub fn client(&self) -> Result<Client> {
        if let Some(token) = var(cenv::TOKEN) {
            let url = self.url.clone().ok_or_else(|| {
                Fail::misuse("STAFET_TOKEN is set but STAFET_URL is not")
                    .way("set STAFET_URL to the server's address")
            })?;
            return build(url, StaticToken::new(token));
        }
        Client::from_profile(self.profiles()?, &self.profile, self.url.clone()).map_err(|e| {
            let m = e.to_string();
            if m.starts_with("not signed in") {
                Fail::new(Exit::Misuse, "not_signed_in", "not signed in")
                    .way("stafet login --url <server>")
                    .way("or set STAFET_URL and STAFET_TOKEN")
            } else {
                Fail::new(Exit::Misuse, "config", m)
            }
        })
    }

    /// The server's URL as this command would reach it, for messages.
    pub fn server_url(&self) -> Option<String> {
        if let Some(u) = &self.url {
            return Some(u.clone());
        }
        let p = self.profiles().ok()?.load(&self.profile).ok()??;
        Some(p.url)
    }

    /// The holder of `task`: the claim `stafet task claim` stored for it,
    /// else `STAFET_TOKEN`, as an agent's run has. Never shown.
    pub fn holder(&self, task: &Id) -> Result<Client> {
        if let Some(c) = Claim::load(task)? {
            return build(c.url, StaticToken::from(c.token));
        }
        if var(cenv::TOKEN).is_some() {
            return self.client();
        }
        Err(
            Fail::new(Exit::Misuse, "no_claim", format!("no claim on {task} here"))
                .way(format!("stafet task claim --id {task}"))
                .way("or run it where STAFET_TOKEN holds the attempt token"),
        )
    }

    /// The caller's own client, or the holder's when this machine holds the
    /// claim: for changes both a holder and an owner may make. A claim that
    /// has ended stays, so the board says it ended.
    pub fn holder_or_self(&self, task: &Id) -> Result<Client> {
        match Claim::load(task)? {
            Some(c) => build(c.url, StaticToken::from(c.token)),
            None => self.client(),
        }
    }

    /// The same, for reading and replying, which an agent still does once
    /// its claim has ended: an ended claim (its token unknown or expired,
    /// or its attempt over) is forgotten, and the caller's own token used.
    pub async fn reader(&self, task: &Id) -> Result<Client> {
        let Some(c) = Claim::load(task)? else {
            return self.client();
        };
        let holder = build(c.url, StaticToken::from(c.token))?;
        match holder.auth().whoami().await {
            Err(e)
                if e.status() == Some(401)
                    || e.code() == Some(stafet_proto::ErrorCode::StaleClaim) =>
            {
                Claim::forget(task);
                self.client()
            }
            _ => Ok(holder),
        }
    }
}

fn build(url: String, cred: StaticToken) -> Result<Client> {
    Client::builder(url)
        .shared_credential(Arc::new(cred))
        .build()
        .map_err(|e| Fail::new(Exit::Misuse, "config", e.to_string()))
}
