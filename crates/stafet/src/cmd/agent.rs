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
    #[command(after_help = "example:\n  stafet agent init agents/fixer --owner team:web")]
    Init {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Its name; the folder's by default.
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "team:web")]
        owner: Principal,
    },
    /// Read an agent.yaml and say what it would register.
    #[command(after_help = "example:\n  stafet agent check agents/fixer")]
    Check {
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Register an agent, or change it, from its folder.
    #[command(after_help = "example:\n  stafet agent apply agents/fixer --pin")]
    Apply {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Pin it to the folder's git commit, so runners fetch exactly that.
        #[arg(long)]
        pin: bool,
    },
    /// List the agents you can see.
    #[command(after_help = "example:\n  stafet agent list")]
    List,
    /// Show one agent.
    #[command(after_help = "example:\n  stafet agent show agent:web/fixer")]
    Show { name: Principal },
    /// Remove an agent from the directory.
    #[command(after_help = "example:\n  stafet agent remove agent:web/fixer")]
    Remove { name: Principal },
}

pub async fn run(ctx: &Ctx, cmd: AgentCmd) -> Result<()> {
    match cmd {
        AgentCmd::Init { dir, name, owner } => init(ctx, &dir, name, &owner),
        AgentCmd::Check { dir } => {
            let (f, name) = load(&dir)?;
            let (_, put) = f.to_put(None)?;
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
                ("concurrent", put.limits.concurrent.to_string()),
            ]);
            Ok(())
        }
        AgentCmd::Apply { dir, pin } => {
            let (f, _) = load(&dir)?;
            let source = if pin { Some(pin_from_git(&dir)?) } else { None };
            let (name, put) = f.to_put(source)?;
            let a = ctx
                .client()?
                .agents()
                .put(&name, &put)
                .await
                .doing("register the agent")?;
            if ctx.out.json {
                ctx.out.doc(&a);
            } else {
                println!("applied  {}  version {}", a.name, a.version);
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
                        format!("{} claimed", a.claimed),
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

fn load(dir: &Path) -> Result<(AgentFile, Principal)> {
    let f = AgentFile::load(dir).map_err(|e| {
        Fail::misuse(e.to_string()).way(format!("stafet agent init {}", dir.display()))
    })?;
    let name = f.principal()?;
    Ok((f, name))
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
    let secrets = run
        .map(|r| {
            r.secrets
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    pairs(&[
        ("agent", a.name.to_string()),
        ("owner", a.owner.to_string()),
        ("about", a.card.description.clone()),
        ("takes from", list(&a.takes_from)),
        ("runs", run.map(how).unwrap_or_default()),
        (
            "pool",
            run.and_then(|r| r.runs_on.as_ref())
                .and_then(|o| o.pool.clone())
                .unwrap_or_default(),
        ),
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
                "{}, {} claimed",
                if a.online { "online" } else { "offline" },
                a.claimed
            ),
        ),
        ("version", a.version.to_string()),
        ("updated", ago(a.updated_at)),
    ]);
}

fn init(ctx: &Ctx, dir: &Path, name: Option<String>, owner: &Principal) -> Result<()> {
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
    let body = template(&name, owner);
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
        "# What this agent is, who may instruct it, and how a runner runs it.
name: {name}
owner: {owner}
card:
  description: Say in one sentence what this agent does, for the inbox to route by.
  skills: []
takes_from: [{owner}, agent:inbox]
limits: {{ concurrent: 1, attempt: 30m }}
run:
  # The thread is on standard input; exit 0 completes with standard output.
  command: [sh, -c, 'cat > /dev/null; echo done']
"
    )
}
