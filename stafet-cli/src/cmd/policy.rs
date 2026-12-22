//! `policy`: Cedar policies that say which agents may take which tasks.
//! `team`, `takes-from` and `allow` write the common ones from the built-in
//! templates; they go through the same route as `put`, so who may write
//! what applies to them too.

use std::path::PathBuf;

use clap::Subcommand;
use stafet_policy::{join_policy, takes_from_policy, team_policy};
use stafet_proto::{
    ChannelPath, Id, Principal,
    api::policies::{PoliciesQuery, Policy, PolicyEffect},
};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, pairs, print_table},
};

#[derive(Subcommand)]
pub enum PolicyCmd {
    /// Store a policy from a file, or `--source`, or standard input; with
    /// `--replace`, as the next version of one you wrote.
    #[command(
        after_help = "examples:\n  stafet policy put ./no-payments.cedar\n  stafet policy put --source 'forbid (principal, action == Action::\"take\", resource in Channel::\"payments\");'\n  stafet policy put ./v2.cedar --replace pol_0193b2c0f0a07000800000000000000a"
    )]
    Put {
        /// A file of Cedar source; `-` or nothing reads standard input.
        file: Option<PathBuf>,
        #[arg(long, conflicts_with = "file")]
        source: Option<String>,
        /// Make this the next version of that policy.
        #[arg(long, value_name = "ID")]
        replace: Option<Id>,
    },
    /// List the policies you may see.
    #[command(
        after_help = "examples:\n  stafet policy list\n  stafet policy list --under payments --writer user:ada --history"
    )]
    List {
        /// Only those on this channel path or beneath it.
        #[arg(long, value_name = "PATH")]
        under: Option<ChannelPath>,
        #[arg(long, value_name = "PRINCIPAL")]
        writer: Option<Principal>,
        /// Include retired ones.
        #[arg(long)]
        retired: bool,
        /// Show every version of each.
        #[arg(long)]
        history: bool,
    },
    /// Show a policy at its latest version.
    #[command(after_help = "example:\n  stafet policy show pol_0193b2c0f0a07000800000000000000a")]
    Show { id: Id },
    /// Show every version of a policy, newest first.
    #[command(
        after_help = "example:\n  stafet policy history pol_0193b2c0f0a07000800000000000000a"
    )]
    History { id: Id },
    /// Retire a policy: it no longer applies; its versions stay.
    #[command(
        after_help = "example:\n  stafet policy retire pol_0193b2c0f0a07000800000000000000a --reason 'moved'"
    )]
    Retire {
        id: Id,
        #[arg(long)]
        reason: Option<String>,
    },
    /// The agents of a team's accounts take work opened, posted and started
    /// by the team in channels under PATH.
    #[command(after_help = "example:\n  stafet policy team platform payments")]
    Team { team: String, path: ChannelPath },
    /// This agent takes tasks posted by any of these: a user, a service
    /// account, an agent, a hook, or `team:NAME` for anyone in it.
    #[command(after_help = "example:\n  stafet policy takes-from web/fixer user:ada team:platform")]
    TakesFrom {
        agent: String,
        #[arg(required = true)]
        authors: Vec<Principal>,
    },
    /// This agent takes any task under PATH.
    #[command(after_help = "example:\n  stafet policy allow web/fixer web")]
    Allow { agent: String, path: ChannelPath },
}

fn agent(name: &str) -> Result<Principal> {
    let bare = name.strip_prefix("agent:").unwrap_or(name);
    Principal::agent(bare).map_err(|e| Fail::misuse(e.to_string()))
}

fn team(name: &str) -> Result<Principal> {
    let bare = name.strip_prefix("team:").unwrap_or(name);
    Principal::team(bare).map_err(|e| Fail::misuse(e.to_string()))
}

fn rendered(r: Result<String, stafet_policy::Error>) -> Result<String> {
    r.map_err(|e| Fail::misuse(e.to_string()))
}

fn scope(p: &Policy) -> String {
    format!(
        "{} {} {} {}",
        match p.effect {
            PolicyEffect::Permit => "permit",
            PolicyEffect::Forbid => "forbid",
        },
        serde_json::to_value(p.action)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        p.principal
            .as_ref()
            .map_or("any".to_owned(), ToString::to_string),
        p.path
            .as_ref()
            .map_or("everywhere".to_owned(), |c| c.to_string()),
    )
}

fn show_one(ctx: &Ctx, p: &Policy) {
    if ctx.out.json {
        ctx.out.doc(p);
        return;
    }
    let mut rows = vec![
        ("policy", p.id.to_string()),
        ("version", p.version.to_string()),
        ("is", scope(p)),
        (
            "written by",
            format!("{} {}", p.written_by, ago(p.written_at)),
        ),
    ];
    if let Some(k) = &p.kept_by {
        rows.push(("kept by", k.clone()));
    }
    if let (Some(at), Some(by)) = (p.retired_at, &p.retired_by) {
        rows.push(("retired", format!("{by} {}", ago(at))));
    }
    pairs(&rows);
    println!("\n{}", p.source);
    if !p.history.is_empty() {
        println!();
        for v in &p.history {
            println!("version {}  {} {}", v.version, v.by, ago(v.at));
            println!("{}\n", v.source);
        }
    }
}

async fn store(ctx: &Ctx, source: &str, replace: Option<Id>) -> Result<()> {
    let c = ctx.client()?;
    let p = match replace {
        Some(id) => c
            .policies()
            .replace(&id, source)
            .await
            .doing("replace the policy")?,
        None => c
            .policies()
            .create(source)
            .await
            .doing("store the policy")?,
    };
    if ctx.out.json {
        ctx.out.doc(&p);
    } else {
        println!("stored   {}  version {}  {}", p.id, p.version, scope(&p));
    }
    Ok(())
}

pub async fn run(ctx: &Ctx, cmd: PolicyCmd) -> Result<()> {
    match cmd {
        PolicyCmd::Put {
            file,
            source,
            replace,
        } => {
            let text = match (file, source) {
                (Some(f), None) if f.as_os_str() != "-" => std::fs::read_to_string(&f)
                    .map_err(|e| Fail::misuse(format!("cannot read {}: {e}", f.display())))?,
                (_, s) => input::text(s, "policy")?,
            };
            store(ctx, &text, replace).await
        }
        PolicyCmd::List {
            under,
            writer,
            retired,
            history,
        } => {
            let q = PoliciesQuery {
                under,
                writer,
                retired,
                history,
            };
            let all = ctx
                .client()?
                .policies()
                .list(&q)
                .await
                .doing("list policies")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.policies.is_empty() {
                println!("no policies");
            }
            let rows: Vec<_> = all
                .policies
                .iter()
                .map(|p| {
                    vec![
                        p.id.to_string(),
                        format!("v{}", p.version),
                        scope(p),
                        p.written_by.to_string(),
                        if p.retired_at.is_some() {
                            "retired".to_owned()
                        } else {
                            ago(p.written_at)
                        },
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        PolicyCmd::Show { id } => {
            let p = ctx
                .client()?
                .policies()
                .get(&id, false)
                .await
                .doing("show the policy")?;
            show_one(ctx, &p);
            Ok(())
        }
        PolicyCmd::History { id } => {
            let p = ctx
                .client()?
                .policies()
                .get(&id, true)
                .await
                .doing("show the policy")?;
            show_one(ctx, &p);
            Ok(())
        }
        PolicyCmd::Retire { id, reason } => {
            let p = ctx
                .client()?
                .policies()
                .retire(&id, reason.as_deref())
                .await
                .doing("retire the policy")?;
            if ctx.out.json {
                ctx.out.doc(&p);
            } else {
                println!("retired  {}", p.id);
            }
            Ok(())
        }
        PolicyCmd::Team { team: t, path } => {
            store(ctx, &rendered(team_policy(&team(&t)?, &path))?, None).await
        }
        PolicyCmd::TakesFrom { agent: a, authors } => {
            store(
                ctx,
                &rendered(takes_from_policy(&agent(&a)?, &authors))?,
                None,
            )
            .await
        }
        PolicyCmd::Allow { agent: a, path } => {
            store(ctx, &rendered(join_policy(&agent(&a)?, &path))?, None).await
        }
    }
}
