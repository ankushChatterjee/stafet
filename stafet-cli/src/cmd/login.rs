//! `login`, `logout`, `whoami`. A login is a profile in the state folder:
//! the server's URL, an access token and a rotating refresh token, 0600.

use std::path::PathBuf;

use clap::Args;
use serde_json::json;
use stafet_client::{Client, Profile};
use stafet_proto::api::identity::{TokenRequest, TokenResponse};

use super::oidc;
use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::pairs,
    state::tilde,
};

/// Sign in to a server, with its identity provider or an invite.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet login --url https://stafet.example.com\n  stafet login --url http://127.0.0.1:7171 --invite ./stafet-bootstrap-invite"
)]
pub struct Login {
    /// Redeem an invite read from this file, or `-` for standard input.
    /// Never pass the invite itself as an argument.
    #[arg(long, value_name = "FILE")]
    invite: Option<PathBuf>,
    /// Sign in on another device, by a code, where no browser opens here.
    #[arg(long)]
    device: bool,
    /// Do not open a browser; print the address to open instead.
    #[arg(long)]
    no_browser: bool,
}

pub async fn login(ctx: &Ctx, a: Login) -> Result<()> {
    let url = match ctx.server_url() {
        Some(u) => u,
        None => {
            return Err(Fail::misuse("which server? give --url")
                .way("stafet login --url https://stafet.example.com"));
        }
    };
    let anon = Client::builder(&url)
        .build()
        .map_err(|e| Fail::misuse(e.to_string()))?;
    let got = match &a.invite {
        Some(path) => {
            let invite = input::secret(Some(path), "invite: ")?;
            anon.auth()
                .token(&TokenRequest::Invite {
                    invite,
                    public_key: None,
                })
                .await
                .doing("redeem the invite")?
        }
        None => oidc::sign_in(&anon, a.device, a.no_browser).await?,
    };
    save(ctx, &url, &got)?;
    if ctx.out.json {
        ctx.out
            .doc(&json!({ "principal": got.principal, "url": url, "profile": ctx.profile }));
        return Ok(());
    }
    pairs(&[
        ("signed in", got.principal.to_string()),
        ("server", url),
        ("profile", ctx.profile.clone()),
    ]);
    Ok(())
}

/// Keeps a login as the current profile.
pub fn save(ctx: &Ctx, url: &str, got: &TokenResponse) -> Result<()> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let p = Profile {
        url: url.trim_end_matches('/').to_owned(),
        principal: Some(got.principal.clone()),
        access_token: Some(got.access_token.clone()),
        access_expires_at: Some(now + got.expires_in as i64),
        refresh_token: got.refresh_token.clone(),
        key_file: None,
    };
    ctx.profiles()?
        .save(&ctx.profile, &p)
        .map_err(|e| Fail::error("io", format!("cannot keep the login: {e}")))
}

/// End the login on the server and forget it here.
#[derive(Args)]
#[command(after_help = "example:\n  stafet logout")]
pub struct Logout {}

pub async fn logout(ctx: &Ctx) -> Result<()> {
    let profiles = ctx.profiles()?;
    if profiles
        .load(&ctx.profile)
        .map_err(|e| Fail::misuse(e.to_string()))?
        .is_none()
    {
        ctx.out.say("not signed in");
        if ctx.out.json {
            ctx.out.doc(&json!({ "revoked": false, "removed": false }));
        }
        return Ok(());
    }
    let revoked = match ctx.client()?.auth().revoke().await {
        Ok(()) => true,
        Err(e) => {
            eprintln!("warning: the server was not told: {e}");
            false
        }
    };
    profiles
        .remove(&ctx.profile)
        .map_err(|e| Fail::error("io", e.to_string()))?;
    if ctx.out.json {
        ctx.out.doc(&json!({ "revoked": revoked, "removed": true }));
    } else {
        let where_ = tilde(&profiles.dir().join(format!("{}.json", ctx.profile)));
        println!("signed out  {where_} removed");
    }
    Ok(())
}

/// Say who the current token is.
#[derive(Args)]
#[command(after_help = "example:\n  stafet whoami")]
pub struct Whoami {}

pub async fn whoami(ctx: &Ctx) -> Result<()> {
    let c = ctx.client()?;
    let me = c.auth().whoami().await.doing("ask who this is")?;
    if ctx.out.json {
        ctx.out.doc(&me);
        return Ok(());
    }
    let teams = me
        .teams
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    pairs(&[
        ("principal", me.principal.to_string()),
        ("session", me.via.map(|v| v.to_string()).unwrap_or_default()),
        (
            "attempt",
            me.attempt
                .map(|a| format!("{} epoch {}", a.task, a.epoch))
                .unwrap_or_default(),
        ),
        ("teams", teams),
        ("server", c.url().as_str().trim_end_matches('/').to_owned()),
    ]);
    Ok(())
}
