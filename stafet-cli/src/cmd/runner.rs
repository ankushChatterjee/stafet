//! `runner`: write a runner's config, and start it. A runner has no
//! identity of its own: it runs as the account `stafet login` (or
//! `stafet service-account login`) signed in, opens a session, and claims
//! for that account's agents. A runner lives in a folder of its own:
//! `runner.yaml`, its records in `state/` (0700, which an agent never sees),
//! and attempts in `work/`.

use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use serde_json::json;
use stafet_kernel::StopSignal;
use stafet_proto::Principal;
use stafet_runner::{Agents, Runner, RunnerConfig};
use tokio::sync::watch;

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::pairs,
    state::{self, tilde},
};

#[derive(Subcommand)]
pub enum RunnerCmd {
    /// Write runner.yaml for this machine. It contacts nothing.
    #[command(
        after_help = "examples:\n  stafet runner init mac-mini --agent agent:web/fixer --isolation sandbox\n  stafet runner init box --all-agents --slots 4 --isolation sandbox --git-base https://github.com/"
    )]
    Init {
        /// A name for the folder, such as `mac-mini`.
        name: String,
        /// An agent it claims for, which the account running it owns;
        /// repeat for more.
        #[arg(
            long = "agent",
            value_name = "AGENT",
            required_unless_present = "all_agents"
        )]
        agents: Vec<Principal>,
        /// Every agent that account owns, and each one it registers later.
        #[arg(long, conflicts_with = "agents")]
        all_agents: bool,
        /// Its folder; `runners/<name>` in the state folder by default.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// A label for its session (`host` is this machine's name already).
        #[arg(long = "label", value_name = "KEY=VALUE")]
        labels: Vec<String>,
        /// Tasks at once.
        #[arg(long, default_value_t = 1)]
        slots: u32,
        /// Clone any repo an agent works on from here, such as
        /// `https://github.com/`, with this machine's own git login.
        #[arg(long, value_name = "URL")]
        git_base: Option<String>,
        /// What an agent can reach on this machine.
        #[arg(long, value_enum, default_value_t = Iso::None)]
        isolation: Iso,
    },
    /// Run as the account you are signed in as until Ctrl-C, which lets
    /// running attempts finish and then ends the session.
    #[command(
        after_help = "examples:\n  stafet runner start mac-mini\n  stafet runner start --config /etc/stafet/runner.yaml"
    )]
    Start {
        /// A folder made by `runner init`, by its name.
        name: Option<String>,
        #[arg(
            long,
            value_name = "FILE",
            env = "STAFET_RUNNER_CONFIG",
            conflicts_with = "name"
        )]
        config: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Iso {
    None,
    Sandbox,
}

pub async fn run(ctx: &Ctx, cmd: RunnerCmd) -> Result<()> {
    match cmd {
        RunnerCmd::Init {
            name,
            agents,
            all_agents,
            dir,
            labels,
            slots,
            git_base,
            isolation,
        } => {
            let e = Init {
                name,
                agents: if all_agents {
                    Agents::All
                } else {
                    Agents::Named(agents)
                },
                dir,
                labels: input::labels(&labels)?,
                slots,
                git_base,
                isolation,
            };
            init(ctx, e)
        }
        RunnerCmd::Start { name, config } => {
            let path = match (config, name) {
                (Some(p), _) => p,
                (None, Some(n)) => default_dir(&n)?.join("runner.yaml"),
                (None, None) => {
                    return Err(Fail::misuse("which runner? give its name or --config")
                        .way("stafet runner start mac-mini"));
                }
            };
            start(ctx, &path).await
        }
    }
}

fn default_dir(name: &str) -> Result<PathBuf> {
    Ok(state::home()?.join("runners").join(name))
}

struct Init {
    name: String,
    agents: Agents,
    dir: Option<PathBuf>,
    labels: stafet_proto::Labels,
    slots: u32,
    git_base: Option<String>,
    isolation: Iso,
}

fn init(ctx: &Ctx, e: Init) -> Result<()> {
    if let Some(a) = e.agents.named().iter().find(|a| !a.is_named_agent()) {
        return Err(Fail::misuse(format!("{a} is not an agent")));
    }
    let dir = match &e.dir {
        Some(d) => d.clone(),
        None => default_dir(&e.name)?,
    };
    let dir = state::private_dir(&dir)?.canonicalize()?;
    let state_dir = state::private_dir(&dir.join("state"))?;
    let config = dir.join("runner.yaml");
    let wrote = if config.exists() {
        false
    } else {
        std::fs::write(&config, runner_yaml(&e, &dir))?;
        // Read back, so a file this writes is one the runner accepts.
        RunnerConfig::load(&config)?;
        true
    };
    if ctx.out.json {
        ctx.out
            .doc(&json!({ "config": config, "state": state_dir, "wrote_config": wrote }));
        return Ok(());
    }
    pairs(&[(
        "config",
        format!(
            "{}{}",
            tilde(&config),
            if wrote { "" } else { " (kept as it was)" }
        ),
    )]);
    println!(
        "start it, as the account you are signed in as: stafet runner start {}",
        e.name
    );
    Ok(())
}

fn runner_yaml(e: &Init, dir: &Path) -> String {
    let Init {
        agents,
        labels,
        slots,
        ..
    } = e;
    let repos = e.git_base.as_ref().map_or(String::new(), |u| {
        format!(
            "workspaces: {{ git_base: {} }}\n",
            serde_json::Value::String(u.clone())
        )
    });
    let agents = match agents {
        Agents::All => "all".to_owned(),
        Agents::Named(_) => format!("[{agents}]"),
    };
    let iso = match e.isolation {
        Iso::None => "{ kind: none }",
        Iso::Sandbox => "{ kind: sandbox, network: board }",
    };
    let labels = if labels.is_empty() {
        String::new()
    } else {
        let pairs: Vec<_> = labels
            .iter()
            .map(|(k, v)| format!("{k}: {}", serde_json::Value::String(v.clone())))
            .collect();
        format!("labels: {{ {} }}\n", pairs.join(", "))
    };
    format!(
        "# Written by stafet runner init. docs/13_runner.md says what each field does.
agents: {agents}
state_dir: {state}
work_dir: {work}
slots: {slots}
{labels}isolation: {iso}
{repos}",
        state = dir.join("state").display(),
        work = dir.join("work").display(),
    )
}

async fn start(ctx: &Ctx, path: &Path) -> Result<()> {
    let cfg = RunnerConfig::load(path).map_err(|e| {
        Fail::misuse(e.to_string()).way("stafet runner init NAME --agent AGENT writes one")
    })?;
    super::serve::logs("stafet_runner=info,warn");
    let agents = cfg.agents.to_string();
    let board = ctx.client()?;
    // Signs in now, so a login the board does not know fails here, and
    // a runner never runs as an agent or an attempt.
    let me = board.auth().whoami().await.doing("sign in")?;
    if !me.principal.is_account() || me.attempt.is_some() {
        return Err(Fail::misuse(format!(
            "a runner runs as a person or a service account, not {}",
            me.principal
        ))
        .way("stafet login, or stafet service-account login svc:NAME --invite FILE"));
    }
    let url = board.url().as_str().trim_end_matches('/').to_owned();
    // Listening before it says it runs, so no stop is missed.
    let mut stop =
        StopSignal::listen().map_err(|e| Fail::error("runner", format!("signals: {e}")))?;
    let rt = Runner::from_config(cfg, board)?;
    if ctx.out.json {
        ctx.out
            .line(&json!({ "account": me.principal, "url": url, "agents": agents }));
    } else {
        // One write: a caller that reads only the first line and closes the
        // pipe must not break the rest of it.
        print!(
            "running  {}\nboard    {url}\nagents   {agents}\n\nstop with Ctrl-C\n",
            me.principal
        );
    }
    let (tx, rx) = watch::channel(false);
    let mut run = tokio::spawn(rt.run(rx));
    tokio::select! {
        r = &mut run => return r.map_err(|e| Fail::error("runner", e.to_string()))?.map_err(Fail::from),
        () = stop.recv() => {}
    }
    eprintln!("stopping: running attempts may finish; Ctrl-C or kill again to stop at once");
    let _ = tx.send(true);
    tokio::select! {
        r = run => r.map_err(|e| Fail::error("runner", e.to_string()))?.map_err(Fail::from),
        () = stop.recv() => Err(Fail::interrupted()),
    }
}
