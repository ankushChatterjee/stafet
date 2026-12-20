//! `runner`: enroll this machine's runner, start it, list and remove
//! runners. A runner lives in a folder of its own: `runner.yaml`, its key
//! in `state/` (0600, which an agent never sees), and attempts in `work/`.

use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use serde_json::json;
use stafet_client::Client;
use stafet_proto::{
    Principal,
    api::identity::{Runner as RunnerInfo, TokenRequest},
};
use stafet_runner::{Runner, RunnerConfig, identity};
use tokio::sync::watch;

use crate::{
    ctx::Ctx,
    fail::{Doing, Fail, Result},
    input,
    out::{ago, pairs, print_table},
    state::{self, tilde},
};

#[derive(Subcommand)]
pub enum RunnerCmd {
    /// Make this machine's runner key and enroll it, then write runner.yaml.
    #[command(
        after_help = "example:\n  stafet runner enroll mac-mini --agent agent:web/fixer --isolation sandbox"
    )]
    Enroll {
        /// The runner's name, such as `mac-mini`.
        name: String,
        /// An agent it claims for; repeat for more.
        #[arg(long = "agent", value_name = "AGENT", required = true)]
        agents: Vec<Principal>,
        /// Its folder; `runners/<name>` in the state folder by default.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// A pool it says it is in; hosting there still needs a grant.
        #[arg(long = "pool")]
        pools: Vec<String>,
        #[arg(long = "label", value_name = "KEY=VALUE")]
        labels: Vec<String>,
        /// Enroll with a runner invite read from this file, or `-`, rather
        /// than as yourself.
        #[arg(long, value_name = "FILE")]
        invite: Option<PathBuf>,
        /// What an agent can reach on this machine.
        #[arg(long, value_enum, default_value_t = Iso::None)]
        isolation: Iso,
    },
    /// Run the runner until Ctrl-C, which lets running attempts finish.
    #[command(
        after_help = "examples:\n  stafet runner start mac-mini\n  stafet runner start --config /etc/stafet/runner.yaml"
    )]
    Start {
        /// An enrolled runner's name, for its folder in the state folder.
        name: Option<String>,
        #[arg(
            long,
            value_name = "FILE",
            env = "STAFET_RUNNER_CONFIG",
            conflicts_with = "name"
        )]
        config: Option<PathBuf>,
    },
    /// List the runners you own, or every runner for an admin.
    #[command(after_help = "example:\n  stafet runner list")]
    List,
    /// Remove a runner; its tokens stop working at once.
    #[command(after_help = "example:\n  stafet runner remove mac-mini")]
    Remove { name: String },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Iso {
    None,
    Sandbox,
}

pub async fn run(ctx: &Ctx, cmd: RunnerCmd) -> Result<()> {
    match cmd {
        RunnerCmd::Enroll {
            name,
            agents,
            dir,
            pools,
            labels,
            invite,
            isolation,
        } => {
            let e = Enroll {
                name,
                agents,
                dir,
                pools,
                labels: input::labels(&labels)?,
                invite,
                isolation,
            };
            enroll(ctx, e).await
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
        RunnerCmd::List => {
            let all = ctx.client()?.runners().list().await.doing("list runners")?;
            if ctx.out.json {
                ctx.out.doc(&all);
                return Ok(());
            }
            if all.runners.is_empty() {
                println!("no runners");
            }
            let rows: Vec<_> = all.runners.iter().map(row).collect();
            print_table(&rows);
            Ok(())
        }
        RunnerCmd::Remove { name } => {
            ctx.client()?
                .runners()
                .delete(&name)
                .await
                .doing("remove the runner")?;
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

fn row(r: &RunnerInfo) -> Vec<String> {
    vec![
        r.name.to_string(),
        r.owner.to_string(),
        r.pools.join(","),
        ago(r.created_at),
    ]
}

fn default_dir(name: &str) -> Result<PathBuf> {
    Ok(state::home()?
        .join("runners")
        .join(name.trim_start_matches("runner:")))
}

struct Enroll {
    name: String,
    agents: Vec<Principal>,
    dir: Option<PathBuf>,
    pools: Vec<String>,
    labels: stafet_proto::Labels,
    invite: Option<PathBuf>,
    isolation: Iso,
}

async fn enroll(ctx: &Ctx, e: Enroll) -> Result<()> {
    let bare = e.name.trim_start_matches("runner:").to_owned();
    Principal::runner(&bare)?;
    if let Some(a) = e.agents.iter().find(|a| !a.is_agent()) {
        return Err(Fail::misuse(format!("{a} is not an agent")));
    }
    let dir = match e.dir {
        Some(d) => d,
        None => default_dir(&bare)?,
    };
    let dir = absolute(&state::private_dir(&dir)?)?;
    let state_dir = dir.join("state");
    let key = identity::load_or_create_key(&state_dir)?;
    let (url, enrolled) = match &e.invite {
        Some(path) => {
            let url = ctx.server_url().ok_or_else(|| {
                Fail::misuse("which server? give --url")
                    .way("stafet runner enroll NAME --url URL --invite FILE")
            })?;
            let invite = input::secret(Some(path), "invite: ")?;
            let anon = Client::builder(&url)
                .build()
                .map_err(|e| Fail::misuse(e.to_string()))?;
            let got = anon
                .auth()
                .token(&TokenRequest::Invite {
                    invite,
                    public_key: Some(identity::public_jwk(&key)),
                })
                .await
                .doing("redeem the runner's invite")?;
            (url, got.principal)
        }
        None => {
            let c = ctx.client()?;
            let r = identity::enroll(&c, &bare, &key, e.labels, e.pools).await?;
            (c.url().as_str().trim_end_matches('/').to_owned(), r.name)
        }
    };
    let config = dir.join("runner.yaml");
    let wrote = if config.exists() {
        false
    } else {
        std::fs::write(
            &config,
            runner_yaml(&enrolled, &url, &e.agents, &dir, e.isolation),
        )?;
        // Read back, so a file this writes is one the runner accepts.
        RunnerConfig::load(&config)?;
        true
    };
    if ctx.out.json {
        ctx.out
            .doc(&json!({ "runner": enrolled, "config": config, "wrote_config": wrote }));
        return Ok(());
    }
    pairs(&[
        ("enrolled", enrolled.to_string()),
        (
            "config",
            format!(
                "{}{}",
                tilde(&config),
                if wrote { "" } else { " (kept as it was)" }
            ),
        ),
        ("key", tilde(&state_dir.join("runner.key"))),
    ]);
    Ok(())
}

fn absolute(p: &Path) -> Result<PathBuf> {
    Ok(p.canonicalize()?)
}

fn runner_yaml(name: &Principal, url: &str, agents: &[Principal], dir: &Path, iso: Iso) -> String {
    let agents = agents
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let iso = match iso {
        Iso::None => "{ kind: none }",
        Iso::Sandbox => "{ kind: sandbox, network: board }",
    };
    format!(
        "# Written by stafet runner enroll. docs/13_runner.md says what each field does.
name: {name}
url: {url}
agents: [{agents}]
state_dir: {state}
work_dir: {work}
slots: 1
isolation: {iso}
",
        state = dir.join("state").display(),
        work = dir.join("work").display(),
    )
}

async fn start(ctx: &Ctx, path: &Path) -> Result<()> {
    let cfg = RunnerConfig::load(path).map_err(|e| {
        Fail::misuse(e.to_string()).way("stafet runner enroll NAME --agent AGENT writes one")
    })?;
    super::serve::logs("stafet_runner=info,warn");
    let (name, url) = (cfg.name.clone(), cfg.url.clone());
    let agents = cfg
        .agents
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let rt = Runner::from_config(cfg)?;
    // Signs in once now, so a key the board does not know fails here.
    rt.client()
        .auth()
        .whoami()
        .await
        .doing("sign the runner in")?;
    if ctx.out.json {
        ctx.out
            .line(&json!({ "runner": name, "url": url, "agents": agents }));
    } else {
        pairs(&[
            ("running", name.to_string()),
            ("board", url),
            ("agents", agents),
        ]);
        println!("\nstop with Ctrl-C");
    }
    let (tx, rx) = watch::channel(false);
    let mut run = tokio::spawn(rt.run(rx));
    tokio::select! {
        r = &mut run => return r.map_err(|e| Fail::error("runner", e.to_string()))?.map_err(Fail::from),
        _ = tokio::signal::ctrl_c() => {}
    }
    eprintln!("stopping: running attempts may finish; Ctrl-C again to stop at once");
    let _ = tx.send(true);
    tokio::select! {
        r = run => r.map_err(|e| Fail::error("runner", e.to_string()))?.map_err(Fail::from),
        _ = tokio::signal::ctrl_c() => Err(Fail::interrupted()),
    }
}
