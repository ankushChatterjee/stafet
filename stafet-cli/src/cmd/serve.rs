//! `serve`: one copy of the server, configured by `STAFET_*` variables.
//! `--dev` is the same server for one person's machine: loopback only, a
//! master key and the bootstrap invite in the state folder, and the person
//! signed in as an admin as it starts. `--check` says whether a copy could
//! start, without starting it.

use std::{net::SocketAddr, path::Path};

use clap::Args;
use serde_json::json;
use sqlx::Connection;
use stafet_client::Client;
use stafet_kernel::{ADMIN_TEAM, App, Config};
use stafet_proto::{
    Principal,
    api::identity::{TokenRequest, TokenResponse},
};
use stafet_server::access::{
    grants,
    tokens::{self, Mint, TokenKind},
};

use super::login;
use crate::{
    ctx::Ctx,
    fail::{Exit, Fail, Result},
    out::pairs,
    state::{self, tilde},
};

/// Run the server.
#[derive(Args)]
#[command(
    after_help = "examples:\n  stafet serve --dev\n  STAFET_DATABASE_URL=postgres://... stafet serve"
)]
pub struct Serve {
    /// For one person's machine: loopback only, keys kept in the state
    /// folder, and you signed in as an admin.
    #[arg(long)]
    dev: bool,
    /// Check the configuration and the database, and start nothing.
    #[arg(long, conflicts_with = "dev")]
    check: bool,
    /// Where to listen; `STAFET_LISTEN` otherwise.
    #[arg(long, value_name = "ADDR")]
    listen: Option<SocketAddr>,
}

pub async fn serve(ctx: &Ctx, a: Serve) -> Result<()> {
    if a.dev {
        return dev(ctx, a.listen).await;
    }
    let mut config = config()?;
    if let Some(l) = a.listen {
        config.listen = l;
        if std::env::var_os("STAFET_PUBLIC_URL").is_none() {
            config.public_url = format!("http://{l}");
        }
    }
    if a.check {
        return check(ctx, &config).await;
    }
    logs("info");
    let beside: Option<stafet_server::listen::Beside> = super::router::wanted()?
        .then(|| Box::new(super::router::start) as stafet_server::listen::Beside);
    stafet_server::serve(config, beside)
        .await
        .map_err(|e| Fail::error("serve", e.to_string()))
}

fn config() -> Result<Config> {
    Config::from_env().map_err(|e| {
        let m = e.to_string();
        if m.contains("STAFET_DATABASE_URL") {
            no_database()
        } else {
            Fail::misuse(m)
        }
    })
}

fn no_database() -> Fail {
    Fail::new(
        Exit::Misuse,
        "no_database",
        "STAFET_DATABASE_URL is not set",
    )
    .way("scripts/db.sh start runs a Postgres for this checkout and prints its URL")
    .way("export STAFET_DATABASE_URL=$(scripts/db.sh start)")
}

/// A long-running command's log on stderr, without colour; `RUST_LOG`
/// overrides the level.
pub fn logs(default: &str) {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .try_init();
}

/// A database URL without its password, to show.
fn shown(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) if u.password().is_some() => {
            let _ = u.set_password(Some("..."));
            u.to_string()
        }
        _ => url.to_owned(),
    }
}

/// Zero too when the database cannot be read; `check` says so on its own.
async fn unopenable(c: &Config, ring: &stafet_crypto::keyring::Keyring) -> usize {
    match sqlx::PgConnection::connect(&c.database_url).await {
        Ok(mut conn) => stafet_server::secrets::unopenable(&mut conn, ring)
            .await
            .unwrap_or(0),
        Err(_) => 0,
    }
}

async fn check(ctx: &Ctx, c: &Config) -> Result<()> {
    let db = match sqlx::PgConnection::connect(&c.database_url).await {
        Ok(mut conn) => sqlx::query("select 1")
            .execute(&mut conn)
            .await
            .map(|_| "reachable".to_owned())
            .unwrap_or_else(|e| format!("not answering: {e}")),
        Err(e) => format!("not reachable: {e}"),
    };
    let key = match &c.master_key_file {
        None => "none; no secrets, hooks or subscriptions".to_owned(),
        Some(p) => match std::fs::read_to_string(p) {
            Ok(t) => match stafet_crypto::keyring::Keyring::parse(&t) {
                Ok(ring) => match unopenable(c, &ring).await {
                    0 => tilde(p),
                    n => format!("{}: {n} stored secrets need another key", tilde(p)),
                },
                Err(e) => format!("{}: {e}", tilde(p)),
            },
            Err(e) => format!("{}: {e}", tilde(p)),
        },
    };
    let tls = match (&c.tls_cert_file, &c.tls_key_file) {
        (Some(_), Some(_)) => "on".to_owned(),
        (None, None) => "off".to_owned(),
        _ => "set both STAFET_TLS_CERT_FILE and STAFET_TLS_KEY_FILE".to_owned(),
    };
    let login = match (&c.oidc_issuer, &c.oidc_client_id) {
        (Some(i), Some(_)) => i.clone(),
        _ => "invites only".to_owned(),
    };
    let (store, store_ok) = match &c.vault_url {
        None => ("none; runners keep their own".to_owned(), true),
        Some(_) if c.master_key_file.is_none() => ("needs a master key".to_owned(), false),
        Some(u) if found(&c.vault_bin) => (u.clone(), true),
        Some(_) => (format!("no program {}", c.vault_bin.display()), false),
    };
    let ok = store_ok
        && db == "reachable"
        && !key.contains(": ")
        && !tls.starts_with("set")
        && c.master_key_file.as_ref().is_none_or(|p| p.exists());
    if ctx.out.json {
        ctx.out.doc(&json!({
            "ok": ok, "database": db, "listen": c.listen, "url": c.public_url,
            "master_key": key, "tls": tls, "login": login, "credentials": store,
        }));
    } else {
        pairs(&[
            ("database", format!("{}  {db}", shown(&c.database_url))),
            ("listen", c.listen.to_string()),
            ("url", c.public_url.clone()),
            ("master key", key),
            ("tls", tls),
            ("login", login),
            ("credentials", store),
        ]);
    }
    if ok {
        Ok(())
    } else {
        Err(Fail::error(
            "check",
            "the server could not start as configured",
        ))
    }
}

/// Whether `bin` is a program: a path, or a name on `PATH`.
fn found(bin: &Path) -> bool {
    bin.is_file()
        || std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
}

/// The person at this machine, as the dev server's admin.
fn local_admin() -> Principal {
    if let Ok(p) = std::env::var("STAFET_BOOTSTRAP_ADMIN")
        && let Ok(p) = p.parse()
    {
        return p;
    }
    std::env::var("USER")
        .ok()
        .and_then(|u| Principal::user(&u.to_lowercase()).ok())
        .unwrap_or_else(|| Principal::user("dev").expect("a valid name"))
}

async fn dev(ctx: &Ctx, listen: Option<SocketAddr>) -> Result<()> {
    if std::env::var("STAFET_DATABASE_URL").map_or(true, |v| v.is_empty()) {
        return Err(no_database());
    }
    let mut c = config()?;
    let listen = listen
        .or_else(|| std::env::var("STAFET_LISTEN").ok()?.parse().ok())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 7171)));
    if !listen.ip().is_loopback() {
        return Err(
            Fail::misuse(format!("--dev listens on loopback only, not {listen}"))
                .way("stafet serve --dev --listen 127.0.0.1:7171")
                .way("for other machines, run stafet serve with TLS"),
        );
    }
    let dir = state::private_dir(&state::home()?.join("dev"))?;
    let key = dir.join("master-key");
    if !key.exists() {
        stafet_server::generate_master_key(&key).map_err(|e| Fail::error("key", e.to_string()))?;
    }
    let admin = local_admin();
    c.listen = listen;
    c.public_url = format!("http://{listen}");
    c.master_key_file = Some(key);
    c.bootstrap_file = dir.join("bootstrap-invite");
    c.bootstrap_admin = admin.to_string();
    c.files = dir.join("files").display().to_string();
    c.dev = true;
    // With OpenBao installed, one person's machine has the store too.
    if c.vault_url.is_none() && found(&c.vault_bin) {
        c.vault_url = Some(format!("http://{}:{}", listen.ip(), listen.port() + 2));
    }
    logs("warn");
    let tcp = tokio::net::TcpListener::bind(listen).await.map_err(|e| {
        Fail::error("listen", format!("cannot listen on {listen}: {e}"))
            .way("is another stafet serve running? stop it, or")
            .way("stafet serve --dev --listen 127.0.0.1:7172")
    })?;
    let db = shown(&c.database_url);
    let app = App::start(c, stafet_server::features())
        .await
        .map_err(|e| Fail::error("start", format!("cannot start: {e}")))?;
    let invite = admin_invite(&app, &admin).await?;
    if super::router::wanted()? {
        let inner = stafet_server::listen::inner(&app)
            .await
            .map_err(|e| Fail::error("start", e.to_string()))?;
        super::router::start(&app, inner);
    }
    let store = tokio::spawn(stafet_server::vault::supervise(app.ctx().clone()));
    let served = tokio::spawn(app.serve(tcp));
    let url = format!("http://{listen}");
    let got = redeem(&url, invite).await?;
    let profile = dev_profile(ctx, &url)?;
    let as_profile = Ctx::new(ctx.out.json, Some(profile.clone()), Some(url.clone()));
    login::save(&as_profile, &url, &got)?;
    if ctx.out.json {
        ctx.out.line(&json!({
            "url": url, "admin": admin, "profile": profile, "state": dir,
        }));
    } else {
        pairs(&[
            ("serving", url),
            ("database", db),
            ("state", tilde(&dir)),
            ("signed in", format!("{admin}, profile {profile}")),
        ]);
        println!("\nstop with Ctrl-C");
    }
    let served = served.await;
    let _ = store.await;
    match served {
        Ok(r) => r.map_err(|e| Fail::error("serve", e.to_string())),
        Err(e) => Err(Fail::error("serve", e.to_string())),
    }
}

/// Puts `admin` in the admin team and mints a one-time invite for it,
/// straight in the database: the one door the dev server keeps for the
/// person who started it.
async fn admin_invite(app: &App, admin: &Principal) -> Result<stafet_proto::api::Redacted> {
    let fail = |e: stafet_kernel::Error| Fail::error("start", format!("cannot sign you in: {e}"));
    let mut tx = app.ctx().begin_unlocked().await.map_err(fail)?;
    let mut team = grants::team(&mut tx, ADMIN_TEAM)
        .await
        .map_err(fail)?
        .unwrap_or(stafet_proto::api::access::Team {
            name: Principal::team(ADMIN_TEAM).expect("a valid name"),
            members: vec![],
            idp_group: None,
        });
    if !team.members.contains(admin) {
        team.members.push(admin.clone());
        grants::put_team(&mut tx, &team).await.map_err(fail)?;
    }
    let mut m = Mint::new(TokenKind::Invite, admin, 300);
    m.name = Some("dev");
    let minted = tokens::mint(&mut tx, m).await.map_err(fail)?;
    tx.commit().await.map_err(fail)?;
    Ok(minted.token)
}

async fn redeem(url: &str, invite: stafet_proto::api::Redacted) -> Result<TokenResponse> {
    let anon = Client::builder(url)
        .build()
        .map_err(|e| Fail::misuse(e.to_string()))?;
    anon.auth()
        .token(&TokenRequest::Invite {
            invite,
            public_key: None,
        })
        .await
        .map_err(|e| Fail::client("sign you in", e))
}

/// The current profile, unless it is a login to another server; then `dev`.
fn dev_profile(ctx: &Ctx, url: &str) -> Result<String> {
    let current = ctx
        .profiles()?
        .load(&ctx.profile)
        .map_err(|e| Fail::misuse(e.to_string()))?;
    Ok(match current {
        Some(p) if p.url.trim_end_matches('/') != url => "dev".into(),
        _ => ctx.profile.clone(),
    })
}

/// `keys new`: a master key file, made once and never replaced.
pub fn new_key(ctx: &Ctx, path: &Path) -> Result<()> {
    stafet_server::generate_master_key(path).map_err(|e| {
        Fail::error("key", e.to_string()).way("a key file is never replaced; pick a new path")
    })?;
    if ctx.out.json {
        ctx.out.doc(&json!({ "path": path }));
    } else {
        println!("made  {}", tilde(path));
        println!(
            "keep a copy: lose it and what it seals (hook secrets, subscription keys) is gone"
        );
    }
    Ok(())
}

/// `keys rewrap`: seals every stored value under the key file's first key.
pub async fn rewrap(ctx: &Ctx) -> Result<()> {
    let c = config()?;
    if c.master_key_file.is_none() {
        return Err(Fail::misuse("STAFET_MASTER_KEY_FILE is not set")
            .way("list the new key first in the key file, the old ones below it"));
    }
    logs("warn");
    let r = stafet_server::rewrap_secrets(c)
        .await
        .map_err(|e| Fail::error("rewrap", e.to_string()))?;
    if ctx.out.json {
        ctx.out.doc(&json!({ "rewrapped": r }));
    } else {
        pairs(&[
            ("secrets", r.secrets.to_string()),
            ("hooks", r.hooks.to_string()),
            ("subscriptions", r.subscriptions.to_string()),
        ]);
    }
    Ok(())
}
