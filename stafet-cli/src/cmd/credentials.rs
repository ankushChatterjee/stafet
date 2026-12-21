//! `credentials`: the audit of use. The board holds no credential; each
//! runner holds its own (`credentials:` in `runner.yaml`) and reports what
//! its proxy was asked to do with them, by name.

use clap::Subcommand;
use stafet_proto::{Id, Principal, api::credentials::UsesQuery};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    out::{ago, print_table},
};

#[derive(Subcommand)]
pub enum CredentialsCmd {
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
    let CredentialsCmd::Uses {
        account,
        credential,
        agent,
        task,
        limit,
    } = cmd;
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
