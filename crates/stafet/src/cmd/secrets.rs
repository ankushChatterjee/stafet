//! `secrets`: values go in and never come out. `set` reads the value from
//! a file, standard input, or a prompt that does not echo; never from an
//! argument, which `ps` and shell history would show.

use std::path::PathBuf;

use clap::Subcommand;
use serde_json::json;
use stafet_proto::{Principal, api::secrets::PutSecret};

use crate::{
    ctx::Ctx,
    fail::{Doing, Result},
    input,
    out::{ago, print_table},
};

#[derive(Subcommand)]
pub enum SecretsCmd {
    /// Store a value, or a new version of one.
    #[command(
        after_help = "examples:\n  stafet secrets set GITHUB_TOKEN --owner team:web\n  gh auth token | stafet secrets set GITHUB_TOKEN --owner team:web --from -"
    )]
    Set {
        name: String,
        /// Who manages it: you, or a team you are in.
        #[arg(long)]
        owner: Option<Principal>,
        /// Read the value from this file, or `-` for standard input.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
    },
    /// List the secrets you manage, without values.
    #[command(after_help = "example:\n  stafet secrets list")]
    List,
    /// Remove a secret and its grants; its audit stays.
    #[command(after_help = "example:\n  stafet secrets remove GITHUB_TOKEN")]
    Remove { name: String },
    /// Show every release of a secret, and what was done with it.
    #[command(after_help = "example:\n  stafet secrets audit GITHUB_TOKEN")]
    Audit { name: String },
    /// Seal every stored value under the master key file's first key.
    /// Run where the server runs; it needs the database and the key file.
    #[command(
        after_help = "example:\n  STAFET_MASTER_KEY_FILE=/etc/stafet/keys stafet secrets rewrap"
    )]
    Rewrap,
}

pub async fn run(ctx: &Ctx, cmd: SecretsCmd) -> Result<()> {
    match cmd {
        SecretsCmd::Rewrap => return super::serve::rewrap(ctx).await,
        SecretsCmd::Set { name, owner, from } => {
            let c = ctx.client()?;
            let owner = match owner {
                Some(o) => o,
                None => c.auth().whoami().await.doing("find who you are")?.principal,
            };
            let value = input::secret(from.as_deref(), &format!("value of {name}: "))?;
            let info = c
                .secrets()
                .put(&name, &PutSecret { value, owner })
                .await
                .doing("store the secret")?;
            if ctx.out.json {
                ctx.out.doc(&info);
            } else {
                println!(
                    "stored  {}  version {}  owner {}",
                    info.name, info.version, info.owner
                );
            }
        }
        SecretsCmd::List => {
            let all = ctx.client()?.secrets().list().await.doing("list secrets")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.secrets.is_empty() {
                println!("no secrets");
            }
            let rows: Vec<_> = all
                .secrets
                .iter()
                .map(|s| {
                    vec![
                        s.name.clone(),
                        s.owner.to_string(),
                        format!("version {}", s.version),
                        ago(s.updated_at),
                    ]
                })
                .collect();
            print_table(&rows);
        }
        SecretsCmd::Remove { name } => {
            ctx.client()?
                .secrets()
                .delete(&name)
                .await
                .doing("remove the secret")?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "removed": name }));
            } else {
                println!("removed  {name}");
            }
        }
        SecretsCmd::Audit { name } => {
            let a = ctx
                .client()?
                .secrets()
                .audit(&name)
                .await
                .doing("read the audit")?;
            if ctx.out.json {
                ctx.out.doc(&a);
                return Ok(());
            }
            if a.entries.is_empty() {
                println!("never released");
            }
            for e in &a.entries {
                let who = e
                    .agent
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let via = e
                    .runner
                    .as_ref()
                    .map(|r| format!(" via {r}"))
                    .unwrap_or_default();
                let what = if e.allowed {
                    "released".to_owned()
                } else {
                    format!("refused: {}", e.reason.clone().unwrap_or_default())
                };
                let task = e.task.map(|t| format!(" for {t}")).unwrap_or_default();
                println!("{}  {what}  {who}{via}{task}", ago(e.at));
                for u in &e.uses {
                    println!("  {} {}{}  {}", u.method, u.host, u.path, u.status);
                }
            }
        }
    }
    Ok(())
}
