//! `agent`: an agent is a folder with an `agent.yaml`. `check` reads it,
//! `apply` registers it, `list`, `show` and `remove` work on the directory.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use serde_json::json;
use stafet_proto::{Agent, Principal};
use stafet_runner::{AGENT_FILE, AgentFile, pin_from_git};

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    out::{ago, first_line, pairs, print_table},
    state::tilde,
};

#[derive(Subcommand)]
pub enum AgentCmd {
    /// Write a starting agent.yaml in a folder.
    #[command(after_help = "example:\n  stafet agent init agents/fixer --owner svc:ci")]
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Its name; the folder's by default.
        #[arg(long)]
        name: Option<String>,
        /// The account that owns it and runs it: a user or a service
        /// account. The login's own by default.
        #[arg(long)]
        owner: Option<Principal>,
    },
    /// Read an agent.yaml and say what it would register.
    #[command(after_help = "example:\n  stafet agent check agents/fixer")]
    Check {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Own it as this account, whatever the file says.
        #[arg(long)]
        owner: Option<Principal>,
    },
    /// Register an agent, or change it, from its folder.
    #[command(after_help = "example:\n  stafet agent apply agents/fixer --pin")]
    Apply {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Pin it to the folder's git commit, so runners fetch exactly that.
        #[arg(long)]
        pin: bool,
        /// Own it as this account (yours, or a service account you manage),
        /// whatever the file says. Without it and without `owner:` in the
        /// file, it is yours.
        #[arg(long)]
        owner: Option<Principal>,
    },
    /// List the agents you can see.
    #[command(after_help = "example:\n  stafet agent list")]
    List,
    /// Show one agent.
    #[command(after_help = "example:\n  stafet agent show agent:web/fixer")]
    Show { name: Principal },
    /// Every version applied to an agent: number, digest, when, who, and
    /// the version a rollback copied back.
    #[command(after_help = "example:\n  stafet agent versions agent:web/fixer")]
    Versions { name: Principal },
    /// Apply an earlier version again, as a new one. The history only
    /// grows; running attempts finish on the version they started with.
    #[command(
        after_help = "examples:\n  stafet agent rollback agent:web/fixer\n  stafet agent rollback agent:web/fixer --to 3"
    )]
    Rollback {
        name: Principal,
        /// The version to copy back; the one before the current by default.
        #[arg(long, value_name = "N")]
        to: Option<u64>,
    },
    /// Remove an agent from the directory.
    #[command(after_help = "example:\n  stafet agent remove agent:web/fixer")]
    Remove { name: Principal },
}

pub async fn run(ctx: &Ctx, cmd: AgentCmd) -> Result<()> {
    match cmd {
        AgentCmd::Init { dir, name, owner } => init(ctx, &dir, name, owner).await,
        AgentCmd::Check { dir, owner } => {
            let (mut f, name) = load(&dir)?;
            if owner.is_some() {
                f.owner = owner;
            }
            let who = signed_in(ctx)
                .await
                .unwrap_or_else(|_| "user:you".parse().expect("a principal"));
            let (_, put) = f.to_put(None, &who)?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "name": name, "agent": put }));
                return Ok(());
            }
            let run = put.run.as_ref();
            pairs(&[
                ("name", name.to_string()),
                ("owner", put.owner.to_string()),
                ("takes from", list(&put.takes_from)),
                (
                    "runs",
                    run.map(how).unwrap_or_else(|| "nowhere; no run".into()),
                ),
                (
                    "cap",
                    put.limits
                        .concurrent
                        .map_or("none; its sessions' slots decide".into(), |c| c.to_string()),
                ),
            ]);
            Ok(())
        }
        AgentCmd::Apply { dir, pin, owner } => {
            let (mut f, _) = load(&dir)?;
            if owner.is_some() {
                f.owner = owner;
            }
            let source = if pin { Some(pin_from_git(&dir)?) } else { None };
            let (name, put) = f.to_put(source, &signed_in(ctx).await?)?;
            let a = ctx
                .client()?
                .agents()
                .put(&name, &put)
                .await
                .doing("register the agent")?;
            if ctx.out.json {
                ctx.out.doc(&a);
            } else {
                println!(
                    "applied  {}  version {}  {}",
                    a.name,
                    a.version,
                    short(&a.digest)
                );
            }
            Ok(())
        }
        AgentCmd::List => {
            let all = ctx.client()?.agents().list().await.doing("list agents")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.agents.is_empty() {
                println!("no agents");
            }
            let rows: Vec<_> = all
                .agents
                .iter()
                .map(|a| {
                    vec![
                        a.name.to_string(),
                        a.owner.to_string(),
                        if a.online { "online" } else { "offline" }.into(),
                        format!("{} of {} slots", a.claimed, a.capacity),
                        match wants(&a.wants) {
                            w if w.is_empty() => String::new(),
                            w => format!("wants {w}"),
                        },
                        first_line(&a.card.description, 80),
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        AgentCmd::Show { name } => {
            let a = ctx
                .client()?
                .agents()
                .get(&name)
                .await
                .doing("show the agent")?;
            show(ctx, &a);
            Ok(())
        }
        AgentCmd::Versions { name } => {
            let all = ctx
                .client()?
                .agents()
                .versions(&name)
                .await
                .doing("list the agent's versions")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            let rows: Vec<_> = all
                .versions
                .iter()
                .map(|v| {
                    vec![
                        v.version.to_string(),
                        short(&v.digest),
                        ago(v.at),
                        v.by.to_string(),
                        v.rolled_back_to
                            .map(|n| format!("rolled back to {n}"))
                            .unwrap_or_default(),
                    ]
                })
                .collect();
            print_table(&rows);
            Ok(())
        }
        AgentCmd::Rollback { name, to } => {
            let client = ctx.client()?;
            let before = client.agents().get(&name).await.doing("read the agent")?;
            let a = client
                .agents()
                .rollback(&name, to)
                .await
                .doing("roll the agent back")?;
            if ctx.out.json {
                ctx.out.doc(&a);
            } else if a.version == before.version {
                println!(
                    "unchanged  {}  version {} already is that",
                    a.name, a.version
                );
            } else {
                println!(
                    "rolled back  {}  version {}  {}",
                    a.name,
                    a.version,
                    short(&a.digest)
                );
            }
            Ok(())
        }
        AgentCmd::Remove { name } => {
            ctx.client()?
                .agents()
                .delete(&name)
                .await
                .doing("remove the agent")?;
            if ctx.out.json {
                ctx.out.doc(&json!({ "removed": name }));
            } else {
                println!("removed  {name}");
                println!("ended    every grant, key, token and team place it had");
            }
            Ok(())
        }
    }
}

/// The account the login, or the key in `STAFET_TOKEN`, is for.
async fn signed_in(ctx: &Ctx) -> Result<Principal> {
    if ctx.has_token() {
        let me = ctx.client()?.auth().whoami().await;
        return Ok(me.doing("ask who this is")?.principal);
    }
    ctx.profiles()?
        .load(&ctx.profile)
        .ok()
        .flatten()
        .and_then(|p| p.principal)
        .ok_or_else(|| {
            Fail::misuse("whose agent is it? give --owner, or sign in first")
                .way("stafet agent apply DIR --owner user:you")
        })
}

fn load(dir: &Path) -> Result<(AgentFile, Principal)> {
    let f = AgentFile::load(dir).map_err(|e| {
        Fail::misuse(e.to_string()).way(format!("stafet agent init {}", dir.display()))
    })?;
    let name = f.principal()?;
    Ok((f, name))
}

/// `sha256:` and the first 12 digits: enough to tell versions apart.
fn short(digest: &str) -> String {
    digest.chars().take("sha256:".len() + 12).collect()
}

fn list(v: &[Principal]) -> String {
    if v.is_empty() {
        return "nobody".into();
    }
    v.iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The labels that send an open task its way, as `-l` takes them; one
/// choice from the next by `or`.
fn wants(v: &[stafet_proto::Want]) -> String {
    v.iter()
        .map(|w| {
            let mut s: Vec<String> = w.labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
            s.extend(w.channel.as_ref().map(|c| format!("in {c}")));
            s.join(" ")
        })
        .collect::<Vec<_>>()
        .join(" or ")
}

fn how(r: &stafet_proto::AgentRun) -> String {
    match (&r.command, &r.harness) {
        (Some(c), _) => first_line(&c.join(" "), 60),
        (_, Some(h)) => format!("harness {h}"),
        _ => String::new(),
    }
}

fn show(ctx: &Ctx, a: &Agent) {
    if ctx.out.json {
        ctx.out.doc(a);
        return;
    }
    let run = a.run.as_ref();
    let secrets = run.map(|r| r.secrets.join(", ")).unwrap_or_default();
    pairs(&[
        ("agent", a.name.to_string()),
        ("owner", a.owner.to_string()),
        ("about", a.card.description.clone()),
        ("wants", wants(&a.wants)),
        ("takes from", list(&a.takes_from)),
        ("runs", run.map(how).unwrap_or_default()),
        ("secrets", secrets),
        (
            "pinned",
            a.source
                .as_ref()
                .map(|s| {
                    format!(
                        "{} {} {}",
                        s.repo,
                        &s.commit[..s.commit.len().min(12)],
                        s.path
                    )
                })
                .unwrap_or_default(),
        ),
        (
            "state",
            format!(
                "{}, {} of {} slots claimed",
                if a.online { "online" } else { "offline" },
                a.claimed,
                a.capacity
            ),
        ),
        ("version", format!("{}  {}", a.version, a.digest)),
        ("updated", ago(a.updated_at)),
    ]);
}

async fn init(ctx: &Ctx, dir: &Path, name: Option<String>, owner: Option<Principal>) -> Result<()> {
    let owner = match owner {
        Some(o) => o,
        None => signed_in(ctx).await?,
    };
    let path = dir.join(AGENT_FILE);
    if path.exists() {
        return Err(Fail::misuse(format!("{} is already there", tilde(&path))));
    }
    let name = match name {
        Some(n) => n,
        None => dir
            .canonicalize()
            .ok()
            .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "agent".into()),
    };
    let body = template(&name, &owner);
    // The template must read back as written.
    AgentFile::parse(&body).map_err(|e| Fail::misuse(e.to_string()))?;
    std::fs::create_dir_all(dir)?;
    std::fs::write(&path, body)?;
    if ctx.out.json {
        ctx.out.doc(&json!({ "path": path }));
    } else {
        println!("wrote  {}", tilde(&path));
    }
    Ok(())
}

fn template(name: &str, owner: &Principal) -> String {
    format!(
        "# What this agent is, whose tasks it takes, and how a runner runs it.
name: {name}
owner: {owner}
card:
  description: Say in one sentence what this agent does, for the ranker to route by.
  skills: []
takes_from: [{owner}]
limits: {{ attempt: 30m }}
run:
  # The thread is on standard input; exit 0 completes with standard output.
  command: [sh, -c, 'cat > /dev/null; echo done']
"
    )
}
