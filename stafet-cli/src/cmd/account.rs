//! `service-account` and `session`: who runs things unattended, and what is
//! running. A service account is `svc:NAME`, made by an admin and run by its
//! managers; a session is one runner process of an account.

use std::path::PathBuf;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use clap::Subcommand;
use serde_json::json;
use stafet_client::{Client, Profile};
use stafet_crypto::mldsa::{ALG, SigningKey};
use stafet_proto::{
    Id, Principal,
    api::identity::{PublicJwk, PutServiceAccount, ServiceAccount, SessionsQuery, TokenRequest},
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, pairs, print_table},
    state::{self, tilde, write_private},
};

#[derive(Subcommand)]
pub enum ServiceAccountCmd {
    /// Make a service account, or change who manages it (an admin does).
    #[command(
        after_help = "example:\n  stafet service-account create svc:ci --manager user:ada@acme.com --manager team:platform"
    )]
    Create {
        /// `svc:NAME`, or the bare name.
        name: String,
        /// Who manages it: invites and API keys for it, its sessions, and
        /// applying agents as it. A user or a team; repeat for more.
        #[arg(long = "manager", value_name = "PRINCIPAL")]
        managers: Vec<Principal>,
    },
    /// List the service accounts you manage, or all for an admin.
    #[command(after_help = "example:\n  stafet service-account list")]
    List,
    /// Show one.
    #[command(after_help = "example:\n  stafet service-account show svc:ci")]
    Show { name: String },
    /// Remove one: its sessions end, and its keys, tokens and trust rules go.
    #[command(after_help = "example:\n  stafet service-account remove svc:ci")]
    Remove { name: String },
    /// Sign this machine in as the service account, by a key kept here.
    /// Make the invite with `stafet invite svc:NAME`.
    #[command(
        after_help = "examples:\n  stafet service-account login svc:ci --invite ./ci.invite\n  stafet service-account login svc:ci --key ./ci.key"
    )]
    Login {
        name: String,
        /// Register a new key with this invite, read from this file, or `-`.
        #[arg(long, value_name = "FILE")]
        invite: Option<PathBuf>,
        /// Use this key file (as made by an earlier login) instead of a
        /// new one; with an invite it is the key that is registered.
        #[arg(long, value_name = "FILE")]
        key: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub enum SessionCmd {
    /// List your runner sessions, a service account's, or all (an admin).
    #[command(
        after_help = "examples:\n  stafet session list\n  stafet session list --account svc:ci"
    )]
    List {
        #[arg(long, value_name = "SVC")]
        account: Option<Principal>,
        #[arg(long, conflicts_with = "account")]
        all: bool,
        /// Include ended ones from the last day.
        #[arg(long)]
        ended: bool,
    },
    /// End a session: what it runs stops at its next request.
    #[command(after_help = "example:\n  stafet session end ses_0193b2c0f0a07000800000000000000a")]
    End { id: Id },
}

fn svc(name: &str) -> Result<Principal> {
    let bare = name.strip_prefix("svc:").unwrap_or(name);
    Principal::svc(bare).map_err(|e| Fail::misuse(e.to_string()))
}

fn show(ctx: &Ctx, a: &ServiceAccount) {
    if ctx.out.json {
        ctx.out.doc(a);
        return;
    }
    let managers = a
        .managers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    pairs(&[
        ("account", a.name.to_string()),
        ("managers", managers),
        (
            "key",
            if a.has_key {
                "registered".into()
            } else {
                "none".to_owned()
            },
        ),
        ("made by", a.created_by.to_string()),
        ("made", ago(a.created_at)),
    ]);
}

pub async fn service_account(ctx: &Ctx, cmd: ServiceAccountCmd) -> Result<()> {
    match cmd {
        ServiceAccountCmd::Create { name, managers } => {
            let p = svc(&name)?;
            let a = ctx
                .client()?
                .service_accounts()
                .put(p.name(), &PutServiceAccount { managers })
                .await
                .doing("make the service account")?;
            show(ctx, &a);
            Ok(())
        }
        ServiceAccountCmd::List => {
            let all = ctx
                .client()?
                .service_accounts()
                .list()
                .await
                .doing("list service accounts")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.accounts.is_empty() {
                println!("no service accounts");
            }
            let rows: Vec<_> = all
                .accounts
                .iter()
                .map(|a| {
                    vec![
                        a.name.to_string(),
                        a.managers
                            .iter()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(","),
                        ago(a.created_at),
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        ServiceAccountCmd::Show { name } => {
            let p = svc(&name)?;
            let a = ctx
                .client()?
                .service_accounts()
                .get(p.name())
                .await
                .doing("show the service account")?;
            show(ctx, &a);
            Ok(())
        }
        ServiceAccountCmd::Remove { name } => {
            let p = svc(&name)?;
            ctx.client()?
                .service_accounts()
                .delete(p.name())
                .await
                .doing("remove the service account")?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "removed": p }));
            } else {
                println!("removed  {p}");
                println!("ended    its sessions, keys, tokens and trust rules");
            }
            Ok(())
        }
        ServiceAccountCmd::Login { name, invite, key } => login(ctx, &name, invite, key).await,
    }
}

fn jwk(key: &SigningKey) -> PublicJwk {
    PublicJwk {
        kty: "AKP".into(),
        alg: ALG.into(),
        public: URL_SAFE_NO_PAD.encode(key.public_key().as_bytes()),
    }
}

/// Signs this machine in as `name`. The key stays in a file here (0600);
/// every token is got by signing, so no token is kept.
async fn login(ctx: &Ctx, name: &str, invite: Option<PathBuf>, key: Option<PathBuf>) -> Result<()> {
    let p = svc(name)?;
    let url = ctx.server_url().ok_or_else(|| {
        Fail::misuse("which server? give --url")
            .way("stafet --url URL service-account login svc:NAME --invite FILE")
    })?;
    let (path, signing) = match key {
        Some(path) => {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| Fail::misuse(format!("cannot read {}: {e}", path.display())))?;
            let k = SigningKey::from_stored(text.trim())
                .map_err(|e| Fail::misuse(format!("{}: {e}", path.display())))?;
            (path, k)
        }
        None => {
            if invite.is_none() {
                return Err(Fail::misuse("a new key needs an invite to register it")
                    .way("stafet invite svc:NAME, then --invite FILE"));
            }
            let k = SigningKey::generate().map_err(|e| Fail::error("crypto", e.to_string()))?;
            let dir = state::private_dir(&state::home()?.join("keys"))?;
            let path = dir.join(format!("{}.key", ctx.profile));
            if path.exists() {
                return Err(Fail::misuse(format!(
                    "{} is already there: use it with --key, or choose another --profile",
                    tilde(&path)
                )));
            }
            let stored = k
                .to_stored()
                .map_err(|e| Fail::error("crypto", e.to_string()))?;
            write_private(&path, stored.as_bytes())?;
            (path, k)
        }
    };
    let path = path.canonicalize()?;
    if let Some(file) = &invite {
        let invite = input::secret(Some(file), "invite: ")?;
        let anon = Client::builder(&url)
            .build()
            .map_err(|e| Fail::misuse(e.to_string()))?;
        let got = anon
            .auth()
            .token(&TokenRequest::Invite {
                invite,
                public_key: Some(jwk(&signing)),
            })
            .await
            .doing("redeem the invite")?;
        if got.principal != p {
            return Err(Fail::misuse(format!(
                "the invite is for {}, not {p}",
                got.principal
            )));
        }
    }
    let profile = Profile {
        url: url.trim_end_matches('/').to_owned(),
        principal: Some(p.clone()),
        access_token: None,
        access_expires_at: None,
        refresh_token: None,
        key_file: Some(path.clone()),
    };
    ctx.profiles()?
        .save(&ctx.profile, &profile)
        .map_err(|e| Fail::error("io", format!("cannot keep the login: {e}")))?;
    // Proves the key is the one the board knows.
    let me = ctx
        .client()?
        .auth()
        .whoami()
        .await
        .doing("sign in with the key")?;
    if ctx.out.json {
        ctx.out.doc(
            &json!({ "principal": me.principal, "url": url, "profile": ctx.profile, "key": path }),
        );
        return Ok(());
    }
    pairs(&[
        ("signed in", me.principal.to_string()),
        ("server", url),
        ("profile", ctx.profile.clone()),
        ("key", tilde(&path)),
    ]);
    Ok(())
}

pub async fn session(ctx: &Ctx, cmd: SessionCmd) -> Result<()> {
    let c = ctx.client()?;
    match cmd {
        SessionCmd::List {
            account,
            all,
            ended,
        } => {
            let q = SessionsQuery {
                account,
                all,
                ended,
            };
            let got = c.sessions().list(&q).await.doing("list sessions")?;
            if ctx.out.json {
                ctx.out.doc(&got);
                return Ok(());
            }
            if got.sessions.is_empty() {
                println!("no sessions");
            }
            let rows: Vec<_> = got
                .sessions
                .iter()
                .map(|s| {
                    let state = match (&s.ended, s.live) {
                        (Some(why), _) => format!("ended: {why}"),
                        (None, true) => "live".to_owned(),
                        (None, false) => "not seen".to_owned(),
                    };
                    vec![
                        s.id.to_string(),
                        s.account.to_string(),
                        s.labels.get("host").cloned().unwrap_or_default(),
                        {
                            // A pattern may stand for hundreds.
                            let named = s
                                .agents
                                .iter()
                                .filter(|a| !s.patterns.iter().any(|p| p.matches(a)));
                            let mut l: Vec<_> =
                                s.patterns.iter().map(ToString::to_string).collect();
                            l.extend(named.map(ToString::to_string));
                            if s.patterns.is_empty() {
                                l.join(",")
                            } else {
                                format!("{} ({} now)", l.join(","), s.agents.len())
                            }
                        },
                        format!("{} slots", s.slots),
                        format!("seen {}", ago(s.seen_at)),
                        state,
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        SessionCmd::End { id } => {
            c.sessions().end(&id).await.doing("end the session")?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "ended": id }));
            } else {
                println!("ended  {id}");
            }
            Ok(())
        }
    }
}
