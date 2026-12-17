//! `invite` and `api-key`: the two commands, with `hook` and
//! `subscription`, whose purpose is to show a new token once.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use serde_json::json;
use stafet_proto::{
    Id, Principal,
    api::{
        Redacted,
        identity::{ApiKeyRequest, InviteRequest},
    },
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Result},
    input,
    out::{ago, print_table, span},
    state::{tilde, write_private},
};

/// Make a single-use invite for someone with no way to sign in yet.
#[derive(Args)]
#[command(after_help = "example:\n  stafet invite user:grace@acme.com --ttl 2d")]
pub struct InviteArgs {
    principal: Principal,
    /// How long it is good for.
    #[arg(long, default_value = "7d", value_parser = input::parse_duration)]
    ttl: u64,
    /// Write it to this file (0600) rather than show it.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum ApiKeyCmd {
    /// Make a named, expiring key for a principal; shown once.
    #[command(
        after_help = "example:\n  stafet api-key new agent:web/ci --name github-actions --ttl 90d"
    )]
    New {
        principal: Principal,
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "30d", value_parser = input::parse_duration)]
        ttl: u64,
        /// Write it to this file (0600) rather than show it.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// List keys, without their text.
    #[command(after_help = "example:\n  stafet api-key list")]
    List,
    /// Revoke a key.
    #[command(
        after_help = "example:\n  stafet api-key remove key_0193b2c0f0a07000800000000000000a"
    )]
    Remove { id: Id },
}

/// Shows a new token once, indented to paste, or writes it to a private
/// file and says where.
pub fn show_once(
    ctx: &Ctx,
    what: &str,
    token: &Redacted,
    out: Option<&Path>,
    doc: serde_json::Value,
) -> Result<()> {
    if let Some(p) = out {
        write_private(p, format!("{}\n", token.expose()).as_bytes())?;
        if ctx.out.json {
            let mut d = doc;
            d["file"] = json!(p);
            ctx.out.doc(&d);
        } else {
            println!("{what}  written to {}", tilde(p));
        }
        return Ok(());
    }
    if ctx.out.json {
        let mut d = doc;
        d["token"] = json!(token.expose());
        ctx.out.doc(&d);
    } else {
        println!("{what}, shown once:\n\n    {}\n", token.expose());
    }
    Ok(())
}

pub async fn invite(ctx: &Ctx, a: InviteArgs) -> Result<()> {
    let r = InviteRequest {
        principal: a.principal.clone(),
        ttl: a.ttl,
    };
    let inv = ctx
        .client()?
        .invites()
        .create(&r)
        .await
        .doing("make the invite")?;
    let what = format!("invite for {}, good for {}", a.principal, span(a.ttl));
    let doc = json!({ "principal": a.principal, "expires_at": inv.expires_at });
    show_once(ctx, &what, &inv.token, a.out.as_deref(), doc)?;
    if !ctx.out.json {
        println!("they sign in with: stafet login --url <server> --invite FILE");
    }
    Ok(())
}

pub async fn api_key(ctx: &Ctx, cmd: ApiKeyCmd) -> Result<()> {
    let c = ctx.client()?;
    match cmd {
        ApiKeyCmd::New {
            principal,
            name,
            ttl,
            out,
        } => {
            let r = ApiKeyRequest {
                principal,
                ttl,
                name,
            };
            let made = c.api_keys().create(&r).await.doing("make the key")?;
            let what = format!(
                "key {} for {}, good for {}",
                made.key.name,
                made.key.principal,
                span(ttl)
            );
            show_once(
                ctx,
                &what,
                &made.token,
                out.as_deref(),
                json!({ "key": made.key }),
            )
        }
        ApiKeyCmd::List => {
            let all = c.api_keys().list().await.doing("list keys")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.keys.is_empty() {
                println!("no keys");
            }
            let rows: Vec<_> = all
                .keys
                .iter()
                .map(|k| {
                    vec![
                        k.id.to_string(),
                        k.name.clone(),
                        k.principal.to_string(),
                        format!("ends {}", ago(k.expires_at)),
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        ApiKeyCmd::Remove { id } => {
            c.api_keys().delete(&id).await.doing("revoke the key")?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "removed": id }));
            } else {
                println!("revoked  {id}");
            }
            Ok(())
        }
    }
}
