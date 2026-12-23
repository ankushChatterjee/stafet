//! `credentials`: what agents work with, kept in the store beside the
//! board, and the audit of use. A value goes from here to the store and
//! from there to a runner, never through the board.

use std::path::PathBuf;

use clap::Subcommand;
use stafet_proto::{
    Id, Principal,
    api::credentials::{PutCredential, UsesQuery},
    credentials::Limits,
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, print_table},
};

#[derive(Subcommand)]
pub enum CredentialsCmd {
    /// Keep a credential, or replace its value. Your agents may use it at
    /// their next attempt, on any machine. The value is read from stdin, a
    /// file, or a prompt. Options left out keep what they were. The name is
    /// yours: another account may keep one of the same name.
    #[command(
        after_help = "examples:\n  stafet credentials set GITHUB_TOKEN --host api.github.com < token\n  stafet credentials set GITHUB_TOKEN < new-token\n  stafet credentials set DB_KEY --host db.acme.com --share team:web --from ./key"
    )]
    Set {
        name: String,
        /// A file with the value; `-` is stdin.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
        /// Where it may be sent, such as api.github.com or *.acme.com. Repeatable.
        #[arg(long = "host")]
        hosts: Vec<String>,
        /// The methods it may be used for, or `any`, as at first. Repeatable.
        #[arg(long = "method")]
        methods: Vec<String>,
        /// The path prefixes it may be used under, or `any`, as at first. Repeatable.
        #[arg(long = "path")]
        paths: Vec<String>,
        /// Who else may use it: an agent, an account's agents, or a team's. Repeatable.
        #[arg(long = "share", value_name = "PRINCIPAL")]
        share: Vec<Principal>,
        /// Give the agent the value itself, without limits.
        #[arg(long)]
        expose: bool,
        /// Keep it for a service account you manage, not for yourself.
        #[arg(long, value_name = "ACCOUNT")]
        owner: Option<Principal>,
    },
    /// List the credentials you keep or your agents may use: name, owner, hosts,
    /// who shares it, which of your agents use it. Never a value.
    #[command(after_help = "example:\n  stafet credentials list")]
    List,
    /// Remove a credential and its value.
    #[command(after_help = "example:\n  stafet credentials remove GITHUB_TOKEN")]
    Remove {
        name: String,
        /// Whose it is, when not yours: a service account you manage, or
        /// anyone's if you are an admin.
        #[arg(long, value_name = "ACCOUNT")]
        owner: Option<Principal>,
    },
    /// Read who used which credential, newest first: the agent, the
    /// account, the request, and whether the proxy allowed it. Yours, a
    /// service account you manage (--account), or anyone's if you are an admin.
    #[command(
        after_help = "examples:\n  stafet credentials uses\n  stafet credentials uses --account svc:ci --credential GITHUB_TOKEN --limit 50"
    )]
    Uses {
        /// Whose runners' uses to read; yours when left out (an admin's:
        /// everyone's).
        #[arg(long)]
        account: Option<Principal>,
        #[arg(long)]
        credential: Option<String>,
        #[arg(long)]
        agent: Option<Principal>,
        #[arg(long)]
        task: Option<String>,
        /// At most this many, 1 to 1000 (the default is 100).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=1000))]
        limit: Option<u32>,
    },
}

pub async fn run(ctx: &Ctx, cmd: CredentialsCmd) -> Result<()> {
    match cmd {
        CredentialsCmd::Set {
            name,
            from,
            hosts,
            methods,
            paths,
            share,
            expose,
            owner,
        } => {
            let value = input::secret(from.as_deref(), "value: ")?;
            let given = !(hosts.is_empty() && methods.is_empty() && paths.is_empty());
            let client = ctx.client()?;
            let limits = if given {
                // The board takes the limits whole.
                let kept = client.credentials().list().await;
                let kept = kept.doing("read what the credential is now")?.credentials;
                let me = match &owner {
                    Some(o) => o.clone(),
                    None => {
                        client
                            .auth()
                            .whoami()
                            .await
                            .doing("ask who this is")?
                            .principal
                    }
                };
                let old = kept.into_iter().find(|c| c.name == name && c.owner == me);
                let asked = Limits {
                    hosts,
                    methods,
                    paths,
                };
                Some(changed(old.map(|c| c.limits).unwrap_or_default(), asked))
            } else {
                None
            };
            let p = PutCredential {
                shared_with: (!share.is_empty()).then_some(share),
                limits,
                expose: (given || expose).then_some(expose),
            };
            client
                .credentials()
                .set(owner.as_ref(), &name, &p, &value)
                .await
                .doing("keep the credential")?;
            if ctx.out.json {
                ctx.out.doc(&serde_json::json!({ "name": name }));
            } else {
                println!("kept  {name}; the next attempt uses it");
            }
            Ok(())
        }
        CredentialsCmd::List => list(ctx).await,
        CredentialsCmd::Remove { name, owner } => {
            ctx.client()?
                .credentials()
                .remove(owner.as_ref(), &name)
                .await
                .doing("remove the credential")?;
            if ctx.out.json {
                ctx.out.doc(&serde_json::json!({ "removed": name }));
            } else {
                println!("removed  {name}");
            }
            Ok(())
        }
        CredentialsCmd::Uses {
            account,
            credential,
            agent,
            task,
            limit,
        } => uses(ctx, account, credential, agent, task, limit).await,
    }
}

/// The limits with what was given in place of what was there, so a change
/// to one never lifts another. `any` lifts one.
fn changed(old: Limits, asked: Limits) -> Limits {
    let pick = |old: Vec<String>, new: Vec<String>| match new.as_slice() {
        [] => old,
        [any] if any == "any" => vec![],
        _ => new,
    };
    Limits {
        hosts: pick(old.hosts, asked.hosts),
        methods: pick(old.methods, asked.methods),
        paths: pick(old.paths, asked.paths),
    }
}

async fn list(ctx: &Ctx) -> Result<()> {
    let got = ctx
        .client()?
        .credentials()
        .list()
        .await
        .doing("list the credentials")?;
    if ctx.out.json {
        ctx.out.doc(&got);
        return Ok(());
    }
    if got.credentials.is_empty() {
        println!("no credentials");
        return Ok(());
    }
    let rows: Vec<_> = got
        .credentials
        .iter()
        .map(|c| {
            let shared: Vec<String> = c.shared_with.iter().map(ToString::to_string).collect();
            vec![
                c.name.clone(),
                c.owner.to_string(),
                if c.expose {
                    "given to the agent".into()
                } else {
                    c.limits.hosts.join(", ")
                },
                shared.join(", "),
                c.used_by
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
                ago(c.updated_at),
            ]
        })
        .collect();
    print_table(&rows);
    Ok(())
}

async fn uses(
    ctx: &Ctx,
    account: Option<Principal>,
    credential: Option<String>,
    agent: Option<Principal>,
    task: Option<String>,
    limit: Option<u32>,
) -> Result<()> {
    let task = task
        .map(|t| Id::parse_as(stafet_proto::IdKind::Message, &t))
        .transpose()
        .map_err(|e| Fail::misuse(format!("--task: {e}")))?;
    let q = UsesQuery {
        account,
        credential,
        agent,
        task,
        limit,
    };
    let got = ctx
        .client()?
        .credentials()
        .uses(&q)
        .await
        .doing("read the audit")?;
    if ctx.out.json {
        ctx.out.doc(&got);
        return Ok(());
    }
    if got.uses.is_empty() {
        println!("no uses");
        return Ok(());
    }
    let rows: Vec<_> = got
        .uses
        .iter()
        .map(|u| {
            vec![
                ago(u.at),
                u.credential.clone(),
                u.agent.to_string(),
                u.account.to_string(),
                format!("{} {}{}", u.method, u.host, u.path),
                if u.allowed {
                    "allowed".to_owned()
                } else {
                    format!("refused: {}", u.reason.clone().unwrap_or_default())
                },
                format!("{} #{}", u.task, u.epoch),
            ]
        })
        .collect();
    print_table(&rows);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_one_limit_keeps_the_others() {
        let l = |h: &[&str], m: &[&str], p: &[&str]| {
            let v = |x: &[&str]| x.iter().map(ToString::to_string).collect();
            Limits {
                hosts: v(h),
                methods: v(m),
                paths: v(p),
            }
        };
        let old = || l(&["a.com"], &["GET"], &["/repos"]);
        let got = changed(old(), l(&["b.com"], &[], &[]));
        assert_eq!(got, l(&["b.com"], &["GET"], &["/repos"]));
        let got = changed(old(), l(&[], &["POST"], &["any"]));
        assert_eq!(got, l(&["a.com"], &["POST"], &[]));
    }
}
