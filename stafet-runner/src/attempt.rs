//! One attempt, from a claim to a settled task: fetch the package, make
//! the workspace, release secrets and open the proxy, start the command,
//! renew while it lives and makes progress, check, settle, clean up.
//! Every step that fails settles the task with its reason.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use stafet_client::{Client, StaticToken};
use stafet_proto::resources::has_secret;
use stafet_proto::{
    Agent, ErrorCode, Task, TaskState,
    api::{
        Reason, Redacted,
        tasks::{CheckResult, ClaimedChannel, CompleteRequest, FailKind, FailRequest},
    },
};
use tokio::sync::{mpsc, watch};

use crate::{
    Runner,
    command::agent_command,
    credentials,
    error::{AWAY, Error, Result, patiently},
    isolation::Places,
    prepare::{EnvParts, brief, channel_note, env, results},
    proxy::{Gate, Kept, Proxy, Serves},
    relay::Relay,
    renew::{Renewal, renew_loop},
    supervisor::{Exit, Launch, Process},
};

/// The most of the replies' text a brief carries, besides the root.
const BRIEF_BYTES: usize = 256 * 1024;

/// How an attempt ended, for the log and for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Completed,
    Failed(FailKind),
    Released,
    /// The agent settled the task itself; the runner left it as it was.
    SettledByAgent,
    /// The claim ended under it: a refused renewal, a cancel, or no answer
    /// from the board past the lease. Nothing was settled.
    Lost(String),
    /// Settling failed; the lease will end the claim.
    Unsettled(String),
}

/// Why supervision stopped.
enum Stop {
    Exited,
    Lost(String),
    Stalled,
    Drained,
}

/// Runs one claim to its end.
pub async fn run(
    rt: Arc<Runner>,
    task: Task,
    token: Redacted,
    agent: Agent,
    channel: Option<ClaimedChannel>,
    stop: watch::Receiver<bool>,
) -> Ended {
    let client = rt
        .board
        .with_credential(Arc::new(StaticToken::from(token.clone())));
    let epoch = task.holder.as_ref().map_or(task.epoch, |h| h.epoch);
    let dir = rt
        .cfg
        .work_dir
        .join("attempts")
        .join(format!("{}-{epoch}", task.id));
    let mut a = Attempt {
        rt: rt.clone(),
        client,
        task,
        token,
        agent,
        channel,
        epoch,
        dir,
        proxy: None,
        gate: None,
        relay: None,
        bridge: None,
        places: None,
        vars: Default::default(),
    };
    let ended = match a.start().await {
        Ok((proc, launch)) => a.supervise(proc, launch, stop).await,
        Err(e @ crate::error::Error::Away(_)) => {
            tracing::warn!(task = %a.task.id, error = %e, "gave the task back");
            a.release(&e.to_string()).await
        }
        Err(e) => {
            tracing::warn!(task = %a.task.id, error = %e, "attempt did not start");
            a.fail(
                FailKind::Error,
                format!("the runner could not start it: {e}"),
            )
            .await
        }
    };
    a.close().await;
    tracing::info!(task = %a.task.id, ?ended, "attempt ended");
    ended
}

struct Attempt {
    rt: Arc<Runner>,
    client: Client,
    task: Task,
    token: Redacted,
    agent: Agent,
    channel: Option<ClaimedChannel>,
    epoch: u64,
    dir: PathBuf,
    proxy: Option<Proxy>,
    /// Shut when the claim ends or is lost, so the proxy serves no more.
    gate: Option<Gate>,
    relay: Option<Relay>,
    bridge: Option<crate::isolation::Bridge>,
    places: Option<Places>,
    /// The agent's environment before isolation wrapped it; a check gets it too.
    vars: std::collections::BTreeMap<String, String>,
}

impl Attempt {
    async fn start(&mut self) -> Result<(Process, Launch)> {
        let rt = self.rt.clone();
        let run = self
            .agent
            .run
            .clone()
            .ok_or_else(|| Error::config(format!("{} has no run recipe", self.agent.name)))?;
        if run.workspace.as_deref().is_some_and(|w| w != "none") {
            return Err(Error::config(
                "its declaration has a workspace, which is gone: clone in the command, and apply it again",
            ));
        }
        let argv = agent_command(&run, &rt.stafet_bin)?;
        let acp = crate::prepare::acp_vars(&run, &rt.cfg.harnesses)?;
        let home = self.dir.join("home");
        std::fs::create_dir_all(home.join("tmp"))?;

        let package = match self.agent.source.clone() {
            None => None,
            Some(pin) => {
                let cache = rt.cfg.work_dir.clone();
                let r = rt.clone();
                let step = || {
                    let (r, pin, cache) = (r.clone(), pin.clone(), cache.clone());
                    blocking(move || r.parts.packages.fetch(&pin, &cache))
                };
                Some(patiently(AWAY, step).await?)
            }
        };
        let path = self.dir.join("work");
        std::fs::create_dir_all(&path)?;

        let iso = rt.parts.isolation.as_ref();
        // What the agent declares, and the secrets its channel shares: the
        // runner can get each, or the claim would not have come.
        let mut wanted = self
            .agent
            .run
            .as_ref()
            .map(|r| r.secrets.clone())
            .unwrap_or_default();
        let declared = wanted.clone();
        let shared = self.channel.as_ref().map(|c| c.resources.clone());
        let shared = shared.unwrap_or_default();
        for (name, _) in shared.iter().filter(|(_, o)| has_secret(o)) {
            if !wanted.contains(name) {
                wanted.push(name.clone());
            }
        }
        // This machine's own first; the rest from the store beside the
        // board, read anew for each attempt.
        let mine = credentials::names_for(&rt.cfg.credentials, &self.agent.name);
        let (local, stored): (Vec<_>, Vec<_>) = wanted
            .into_iter()
            .partition(|n| mine.contains(n) || !rt.fetches());
        let mut got = credentials::load(
            &rt.cfg.credentials,
            &rt.parts.sources,
            &self.agent.name,
            &local,
        )
        .await?;
        got.extend(credentials::fetch(&rt.board, &self.task, stored).await?);
        credentials::name_declared(&mut got, &declared);
        if let Some(g) = got
            .iter()
            .find(|g| !g.expose && !g.allow_unisolated && !iso.kind().is_isolated())
        {
            return Err(Error::credential(
                &g.name,
                "its proxy would sit beside an agent that is not isolated",
            ));
        }
        let kept: Vec<_> = got
            .iter()
            .filter(|g| !g.expose)
            .map(|g| {
                let mut k = Kept::bearer(&g.name, g.value.clone(), g.limits.clone());
                k.agents.clone_from(&g.agents);
                k
            })
            .collect();
        let mut ports = vec![];
        if !kept.is_empty() {
            let gate = Gate::open_until(Instant::now() + lease_length(&self.task));
            let session = self.task.holder.as_ref().and_then(|h| h.via);
            let audit = rt.audit.clone();
            let serves = Serves {
                agent: self.agent.name.clone(),
                task: self.task.id,
                epoch: self.epoch,
                gate: gate.clone(),
                sink: Arc::new(move |u| match session {
                    Some(s) => audit.record(s, u),
                    None => tracing::warn!("a credential use has no session to be reported to"),
                }),
            };
            let p = Proxy::start(kept, rt.parts.upstream.clone(), serves).await?;
            ports.push(p.addr.port());
            self.proxy = Some(p);
            self.gate = Some(gate);
        }
        let board_url = if iso.needs_relay() {
            let r = Relay::start(rt.board.anonymous()).await?;
            ports.push(r.addr.port());
            let u = r.url();
            self.relay = Some(r);
            u
        } else {
            rt.board.url().as_str().trim_end_matches('/').to_owned()
        };

        let tail = self
            .client
            .log()
            .thread_tail(&self.task.id, BRIEF_BYTES)
            .await?;
        let mut needed = vec![];
        for id in &self.task.needs {
            // One its agent may not read is left out: the task still runs.
            match self.client.tasks().get(id).await {
                Ok(t) => needed.push(t),
                Err(e) => tracing::warn!(need = %id, error = %e, "no result for the brief"),
            }
        }
        let text = format!(
            "{}{}{}",
            self.channel
                .as_ref()
                .map(|c| channel_note(c, &got))
                .unwrap_or_default(),
            results(&needed),
            brief(&tail)
        );
        let brief_file = home.join("brief.md");
        std::fs::write(&brief_file, &text)?;
        let resources_file = home.join("resources.json");
        std::fs::write(&resources_file, serde_json::json!(shared).to_string())?;

        let places = Places {
            workspace: path.clone(),
            package: package.clone(),
            home: home.clone(),
            state_dir: rt.cfg.state_dir.clone(),
            ports,
            name: format!("{}-{}", self.task.id, self.epoch),
        };
        let vars = env(EnvParts {
            board_url: &board_url,
            token: self.token.expose(),
            task: &self.task.id.to_string(),
            agent: &self.agent.name.to_string(),
            model: self.agent.run.as_ref().and_then(|r| r.model.as_deref()),
            brief: &brief_file,
            resources: &resources_file,
            home: &home,
            isolated: iso.kind().is_isolated(),
            pass: &rt.cfg.env,
            secrets: &got,
            proxies: self.proxy.as_ref().map(Proxy::env).unwrap_or_default(),
            package: package.as_deref(),
            acp,
        });
        self.vars = vars.clone();
        self.bridge = iso.connect(&places)?;
        let launch = iso.wrap(
            Launch {
                argv,
                env: vars,
                cwd: path,
            },
            &places,
        )?;
        self.places = Some(places);
        let proc = Process::spawn(&launch, text.into_bytes(), rt.cfg.timing.output_bytes)?;
        rt.records
            .add(proc.pid, &self.task.id.to_string(), self.epoch)?;
        Ok((proc, launch))
    }

    async fn supervise(
        &mut self,
        mut proc: Process,
        launch: Launch,
        mut stop: watch::Receiver<bool>,
    ) -> Ended {
        let t = self.rt.cfg.timing.clone();
        let lease = lease_length(&self.task);
        let (tx, mut rx) = mpsc::channel(8);
        let home = self
            .places
            .as_ref()
            .map(|p| p.home.clone())
            .unwrap_or_default();
        let renewer = tokio::spawn(renew_loop(
            self.client.clone(),
            self.task.id,
            lease,
            self.rt.clone(),
            home,
            self.gate.clone(),
            tx,
        ));
        // The runner never assumes a renewal it did not get: by its own
        // clock the claim ends a lease after the last one sent and answered.
        let mut deadline = Instant::now() + lease;
        let mut progress = Instant::now();
        let mut seen = workspace_mark(&launch.cwd);
        let mut drain_at: Option<Instant> = None;
        let mut tick = tokio::time::interval(t.progress_every());
        let why = loop {
            let drain_sleep = async {
                match drain_at {
                    Some(d) => tokio::time::sleep_until(d.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = proc.wait() => break Stop::Exited,
                msg = rx.recv() => match msg {
                    Some(Renewal::Renewed(sent)) => deadline = sent + lease,
                    Some(Renewal::Lost(why)) => break Stop::Lost(why),
                    None => {}
                },
                _ = tokio::time::sleep_until(deadline.into()) => {
                    break Stop::Lost("the board could not be reached before the lease ran out".into());
                }
                _ = tick.tick() => {
                    let cwd = launch.cwd.clone();
                    let mark = blocking(move || Ok(workspace_mark(&cwd))).await.ok().flatten();
                    if mark != seen {
                        seen = mark;
                        progress = Instant::now();
                    }
                    let last = progress.max(proc.output.last_output());
                    if last.elapsed() > t.stall() {
                        break Stop::Stalled;
                    }
                }
                changed = stop.changed(), if drain_at.is_none() => {
                    if changed.is_err() || *stop.borrow() {
                        drain_at = Some(Instant::now() + t.drain());
                    }
                }
                _ = drain_sleep => break Stop::Drained,
            }
        };
        renewer.abort();
        // Whatever ended the attempt, its proxy serves nothing from here.
        if let Some(g) = &self.gate {
            g.shut();
        }
        let exit = proc.stop(t.kill_grace()).await;
        if let Some(p) = &self.places {
            self.rt.parts.isolation.cleanup(p);
        }
        self.rt.records.remove(proc.pid);
        match why {
            Stop::Lost(w) => {
                tracing::warn!(task = %self.task.id, why = %w, "claim lost; the process group was stopped");
                Ended::Lost(w)
            }
            Stop::Stalled => {
                let text = format!("no output or workspace change for {:?}", t.stall());
                self.fail(FailKind::Stalled, text).await
            }
            Stop::Drained => self.release("the runner is stopping").await,
            Stop::Exited => self.settle(exit, &proc).await,
        }
    }

    /// After the process exited by itself: 0 completes (after the check),
    /// 75 releases, anything else fails with a retry.
    async fn settle(&mut self, exit: Exit, proc: &Process) -> Ended {
        if !self.still_ours().await {
            return Ended::SettledByAgent;
        }
        match exit {
            Exit::Code(0) => {}
            Exit::Code(75) => return self.release("the agent asked to try again later").await,
            Exit::Code(c) => {
                let text = format!("exited with {c}\n{}", tail(&proc.output.stderr(), 2048));
                return self.fail(FailKind::Error, text).await;
            }
            Exit::Signal => {
                let text = format!("ended by a signal\n{}", tail(&proc.output.stderr(), 2048));
                return self.fail(FailKind::Error, text).await;
            }
        }
        let check = match &self.task.check {
            None => None,
            Some(c) => match self.run_check(&c.command).await {
                Ok(0) => Some(CheckResult { exit: 0 }),
                Ok(code) => {
                    return self
                        .fail(FailKind::Check, format!("the check exited with {code}"))
                        .await;
                }
                Err(e) => return self.fail(FailKind::Check, format!("the check: {e}")).await,
            },
        };
        let req = CompleteRequest {
            text: proc.output.stdout(),
            data: None,
            check,
            // The harness has exited: nothing is left to read the posts.
            // ACP delivers them between turns while it runs.
            if_read: false,
        };
        let r = self.client.tasks().complete(&self.task.id, &req).await;
        self.outcome(r, Ended::Completed)
    }

    /// Whether the claim is still this attempt's: the agent may have
    /// completed, failed or passed the task with its own token.
    async fn still_ours(&self) -> bool {
        match self.client.tasks().get(&self.task.id).await {
            Ok(t) => {
                t.state == TaskState::Claimed && t.holder.is_some_and(|h| h.epoch == self.epoch)
            }
            // Unknown: try to settle, and let the board refuse a stale one.
            Err(_) => true,
        }
    }

    async fn run_check(&self, command: &[String]) -> Result<i32> {
        let places = self
            .places
            .as_ref()
            .ok_or_else(|| Error::Start("no places".into()))?;
        let check = self.rt.parts.isolation.wrap(
            Launch {
                argv: command.to_vec(),
                env: self.vars.clone(),
                cwd: places.workspace.clone(),
            },
            places,
        )?;
        let mut p = Process::spawn(&check, vec![], 4096)?;
        let t = &self.rt.cfg.timing;
        let exit = tokio::select! {
            e = p.wait() => e,
            _ = tokio::time::sleep(t.stall()) => Exit::Signal,
        };
        p.stop(t.kill_grace()).await;
        Ok(match exit {
            Exit::Code(c) => c,
            Exit::Signal => -1,
        })
    }

    async fn fail(&self, kind: FailKind, text: String) -> Ended {
        let req = FailRequest {
            text,
            retry: true,
            kind: Some(kind),
        };
        let r = self.client.tasks().fail(&self.task.id, &req).await;
        self.outcome(r, Ended::Failed(kind))
    }

    async fn release(&self, why: &str) -> Ended {
        let req = Reason {
            reason: Some(why.into()),
        };
        let r = self.client.tasks().release(&self.task.id, &req).await;
        self.outcome(r, Ended::Released)
    }

    fn outcome(&self, r: stafet_client::Result<Task>, ok: Ended) -> Ended {
        match r {
            Ok(_) => ok,
            Err(e)
                if matches!(
                    e.code(),
                    Some(ErrorCode::StaleClaim | ErrorCode::WrongState)
                ) =>
            {
                Ended::SettledByAgent
            }
            Err(e) => Ended::Unsettled(e.to_string()),
        }
    }

    /// Reports what the proxy was asked, then removes what the attempt made.
    async fn close(&mut self) {
        if let Some(g) = &self.gate {
            g.shut();
        }
        if self.proxy.take().is_some() {
            let _ = tokio::time::timeout(Duration::from_secs(5), self.rt.audit.flush()).await;
        }
        self.relay = None;
        let dir = self.dir.clone();
        let _ = blocking(move || Ok(std::fs::remove_dir_all(dir)?)).await;
    }
}

/// The lease the claim came with, from the board's own two times. Five
/// minutes if it gave none.
fn lease_length(task: &Task) -> Duration {
    task.holder
        .as_ref()
        .and_then(|h| Some(h.lease_until?.get() - h.since.get()))
        .and_then(|d| Duration::try_from(d).ok())
        .filter(|d| !d.is_zero())
        .unwrap_or(Duration::from_secs(300))
}

/// A cheap fingerprint of the workspace: files, bytes, newest change.
fn workspace_mark(root: &Path) -> Option<(u64, u64, SystemTime)> {
    let mut acc = (0u64, 0u64, SystemTime::UNIX_EPOCH);
    let mut stack = vec![root.to_path_buf()];
    let mut budget = 20_000;
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            budget -= 1;
            if budget == 0 {
                return Some(acc);
            }
            let Ok(m) = e.metadata() else { continue };
            if let Ok(t) = m.modified() {
                acc.2 = acc.2.max(t);
            }
            if m.is_dir() {
                stack.push(e.path());
            } else {
                acc.0 += 1;
                acc.1 += m.len();
            }
        }
    }
    Some(acc)
}

fn tail(s: &str, n: usize) -> &str {
    let mut i = s.len().saturating_sub(n);
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Error::Start(format!("a blocking step failed: {e}")))?
}
