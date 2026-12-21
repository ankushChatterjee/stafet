//! A scripted board for the runner's tests, on the client's fake: it opens
//! and ends sessions, hands out queued claims, renews or refuses as told,
//! and records how each task was settled.

#![allow(dead_code)]

pub mod upstream;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use stafet_client::{
    Client, StaticToken,
    fake::{FakeBoard, Recorded, Reply},
    proto::{ErrorCode, Id, IdKind, api::identity::OpenSession},
};
use stafet_runner::{
    Ended, Parts, Runner, RunnerConfig, isolation::NoIsolation, package::DirSource,
    spend::SpendFile,
};

/// The account the runner runs as.
pub const ACCOUNT: &str = "user:ada";
pub const AGENT: &str = "agent:web/fixer";
const SINCE: &str = "2026-12-17T08:00:00Z";
/// The session the scripted board opens.
pub const SESSION: &str = "ses_0193b2c0f0a07000800000000000000a";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Renew {
    Ok,
    Refuse,
}

#[derive(Default)]
struct St {
    queue: Vec<(Value, Value)>,
    tasks: HashMap<String, Value>,
    renew: Option<Renew>,
    /// `(action, task, body)` for each settling call.
    settled: Vec<(String, String, Value)>,
    renewals: Vec<Value>,
    /// Each use a runner reported, with the session it named.
    uses: Vec<Value>,
    /// What a claim answers as `channel`, when set.
    channel: Option<Value>,
    /// What `GET /agents/NAME` answers, when set.
    declared: Option<Value>,
    tokens: HashMap<String, String>,
    /// Claims asked for.
    claims: usize,
    /// How long a claim with nothing queued holds; 100 ms unless set.
    idle: Option<Duration>,
    /// How long a granted claim's answer takes to arrive.
    late: Duration,
    /// Each session opened, as asked.
    opened: Vec<Value>,
    ended: Vec<String>,
    /// The `session` of each claim.
    claim_sessions: Vec<Value>,
    /// Answer the next claim as the server does for an ended session.
    end_session: bool,
}

pub struct Board {
    pub fake: FakeBoard,
    st: Arc<Mutex<St>>,
}

/// A task in the board's JSON, claimed at epoch 1 with `lease` seconds.
pub fn task_json(id: &str, lease: u64, check: Option<Vec<&str>>) -> Value {
    let until = time::OffsetDateTime::parse(SINCE, &time::format_description::well_known::Rfc3339)
        .unwrap()
        + time::Duration::seconds(lease as i64);
    let until = until
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    json!({
        "id": id, "channel": "web", "title": "t", "state": "claimed", "owner": "user:ada",
        "assignee": AGENT, "assigned_by": "user:ada",
        "holder": {"agent": AGENT, "account": ACCOUNT, "via": SESSION, "epoch": 1, "since": SINCE, "lease_until": until},
        "epoch": 1, "attempts": 1, "max_attempts": 3, "tried": [], "needs": [],
        "deadline": null, "due": null, "check": check.map(|c| json!({"command": c})),
        "budget_usd": null, "spent_usd": 0.0, "hold": null, "outcome": null,
        "created_at": SINCE, "updated_at": SINCE
    })
}

/// An agent whose run is `command`, with `secrets` declared.
pub fn agent_json(command: &[&str], secrets: Value) -> Value {
    json!({
        "name": AGENT, "owner": "user:admin", "card": {"description": "fixes"},
        "takes_from": [], "limits": {"concurrent": 1},
        "run": {"command": command, "secrets": secrets},
        "source": null, "version": 1, "online": true, "claimed": 1, "updated_at": SINCE
    })
}

pub fn new_id() -> String {
    Id::new(IdKind::Message).to_string()
}

impl Board {
    pub async fn start() -> Self {
        let fake = FakeBoard::start().await;
        let st = Arc::new(Mutex::new(St {
            renew: Some(Renew::Ok),
            ..Default::default()
        }));

        let s = st.clone();
        fake.on("POST", "/sessions", move |r| {
            let req: OpenSession = r.json();
            let at = SINCE;
            let mut st = s.lock().unwrap();
            st.opened.push(serde_json::to_value(&req).unwrap());
            Reply::json(
                201,
                &json!({"id": SESSION, "account": ACCOUNT, "agents": req.agents,
                    "slots": req.slots, "labels": req.labels, "started_at": at,
                    "seen_at": at, "ended_at": null, "ended": null, "live": true}),
            )
        });
        let s = st.clone();
        fake.on("DELETE", "/sessions/*", move |r| {
            let id = r.path.trim_start_matches("/sessions/").to_owned();
            s.lock().unwrap().ended.push(id);
            Reply::json(204, &json!({}))
        });

        let s = st.clone();
        fake.on("POST", "/tasks/*", move |r| task_action(&s, r));
        // After `/tasks/*`, so it wins for this path.
        let s = st.clone();
        fake.on("POST", "/tasks/claim", move |r| {
            let mut st = s.lock().unwrap();
            st.claims += 1;
            let body: Value = r.json();
            st.claim_sessions.push(body["session"].clone());
            if std::mem::take(&mut st.end_session) {
                return Reply::error(ErrorCode::SessionEnded, "the session has ended");
            }
            if st.queue.is_empty() {
                let idle = st.idle.unwrap_or(Duration::from_millis(100));
                return Reply::ok(&json!({"task": null})).after(idle);
            }
            let (task, agent) = st.queue.remove(0);
            let id = task["id"].as_str().unwrap().to_owned();
            let token = format!("stf_t_{}", fastrand::u64(..));
            st.tokens.insert(token.clone(), id.clone());
            st.tasks.insert(id, task.clone());
            Reply::ok(&json!({"task": task, "token": token, "agent": agent, "channel": st.channel}))
                .after(st.late)
        });

        let s = st.clone();
        fake.on("GET", "/tasks/*", move |r| {
            let id = r.path.trim_start_matches("/tasks/");
            match s.lock().unwrap().tasks.get(id) {
                Some(t) => Reply::ok(t),
                None => Reply::error(ErrorCode::NotFound, "no task"),
            }
        });
        fake.on("GET", "/threads/*", |r| {
            let id = r.path.trim_start_matches("/threads/");
            Reply::ok(&json!({"messages": [{
                "id": id, "channel": "web", "seq": 1, "thread": id, "author": "user:ada",
                "via": null, "text": "please fix the bug", "data": null, "at": SINCE,
                "trusted": true, "task": null
            }]}))
        });

        let s = st.clone();
        fake.on("GET", "/agents/*", move |_| {
            match &s.lock().unwrap().declared {
                Some(a) => Reply::ok(a),
                None => Reply::error(ErrorCode::NotFound, "no such agent"),
            }
        });
        let s = st.clone();
        fake.on("POST", "/credentials/uses", move |r| {
            let body: Value = r.json();
            let mut st = s.lock().unwrap();
            for u in body["uses"].as_array().cloned().unwrap_or_default() {
                let mut u = u;
                u["session"] = body["session"].clone();
                st.uses.push(u);
            }
            Reply::ok(&json!({"recorded": body["uses"].as_array().map_or(0, Vec::len)}))
        });
        Self { fake, st }
    }

    pub fn push(&self, task: Value, agent: Value) {
        self.st.lock().unwrap().queue.push((task, agent));
    }

    /// A claim with nothing queued holds for `idle`, as a long-poll does.
    pub fn set_idle(&self, idle: Duration) {
        self.st.lock().unwrap().idle = Some(idle);
    }

    /// A granted claim's answer arrives `late`.
    pub fn set_late(&self, late: Duration) {
        self.st.lock().unwrap().late = late;
    }

    /// The next claim is refused as made through an ended session.
    pub fn end_session_on_next_claim(&self) {
        self.st.lock().unwrap().end_session = true;
    }

    /// Each session opened, as the runner asked for it.
    pub fn opened(&self) -> Vec<Value> {
        self.st.lock().unwrap().opened.clone()
    }

    /// IDs of the sessions ended.
    pub fn ended(&self) -> Vec<String> {
        self.st.lock().unwrap().ended.clone()
    }

    /// The `session` each claim carried.
    pub fn claim_sessions(&self) -> Vec<Value> {
        self.st.lock().unwrap().claim_sessions.clone()
    }

    pub fn claims(&self) -> usize {
        self.st.lock().unwrap().claims
    }

    pub fn set_renew(&self, r: Renew) {
        self.st.lock().unwrap().renew = Some(r);
    }

    /// `GET /agents/NAME` answers this: what the runner checks at start.
    pub fn declare(&self, agent: Value) {
        self.st.lock().unwrap().declared = Some(agent);
    }

    /// Every claim answers this as the task's `channel`.
    pub fn set_channel(&self, channel: Value) {
        self.st.lock().unwrap().channel = Some(channel);
    }

    /// `(action, body)` of each settling call, oldest first.
    pub fn settled(&self) -> Vec<(String, Value)> {
        let st = self.st.lock().unwrap();
        st.settled
            .iter()
            .map(|(a, _, b)| (a.clone(), b.clone()))
            .collect()
    }

    pub fn renewals(&self) -> Vec<Value> {
        self.st.lock().unwrap().renewals.clone()
    }

    /// Each credential use a runner reported, with its session.
    pub fn uses(&self) -> Vec<Value> {
        self.st.lock().unwrap().uses.clone()
    }
}

fn task_action(s: &Mutex<St>, r: &Recorded) -> Reply {
    let mut parts = r.path.trim_start_matches("/tasks/").split('/');
    let (id, action) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let mut st = s.lock().unwrap();
    let holder = r.bearer().and_then(|t| st.tokens.get(t)).cloned();
    let Some(task) = st.tasks.get(id).cloned() else {
        return Reply::error(ErrorCode::NotFound, "no task");
    };
    let live = task["state"] == "claimed" && holder.as_deref() == Some(id);
    if !live {
        return Reply::error(ErrorCode::StaleClaim, "the claim has ended");
    }
    let body: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    if action == "renew" {
        st.renewals.push(body);
        return match st.renew {
            Some(Renew::Ok) => Reply::ok(&json!({"lease_until": "2026-12-17T09:00:00Z"})),
            _ => Reply::error(ErrorCode::StaleClaim, "the claim has ended"),
        };
    }
    let state = match action {
        "complete" => "completed",
        "fail" => "failed",
        "release" => "ready",
        "pass" => "ready",
        _ => return Reply::error(ErrorCode::NotFound, "no such action"),
    };
    st.settled.push((action.into(), id.into(), body));
    let mut t = task;
    t["state"] = json!(state);
    t["holder"] = Value::Null;
    st.tasks.insert(id.into(), t.clone());
    Reply::ok(&t)
}

/// Folders for one runner, and its config with short intervals.
pub struct Dirs {
    pub root: tempfile::TempDir,
}

impl Dirs {
    pub fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
        }
    }

    pub fn state(&self) -> PathBuf {
        self.root.path().join("state")
    }

    pub fn work(&self) -> PathBuf {
        self.root.path().join("work")
    }

    pub fn path(&self, p: &str) -> PathBuf {
        self.root.path().join(p)
    }

    /// A `credentials:` entry named `name` whose value is `value`, kept in
    /// a file here; `extra` is more of its YAML, indented by 4.
    pub fn credential(&self, name: &str, value: &str, extra: &str) -> String {
        let file = self.path(&format!("value-{name}"));
        std::fs::write(&file, value).unwrap();
        format!(
            "  {name}:\n    source: {{ file: {} }}\n{extra}",
            file.display()
        )
    }

    pub fn config(&self, extra: &str) -> RunnerConfig {
        self.config_for(&[AGENT], extra)
    }

    pub fn config_for(&self, agents: &[&str], extra: &str) -> RunnerConfig {
        let yaml = format!(
            "agents: [{}]\nstate_dir: {}\nwork_dir: {}\n{extra}",
            agents.join(", "),
            self.state().display(),
            self.work().display()
        );
        RunnerConfig::parse(&yaml).unwrap()
    }
}

/// Short intervals: claims poll for a second, stop after half a second
/// of grace.
pub const FAST: &str =
    "timing: { claim_wait: 1, kill_grace: 0.5, drain: 1, progress_every: 0.1, stall: 30 }\n";

pub fn parts() -> Parts {
    Parts {
        packages: Box::new(DirSource::default()),
        isolation: Box::new(NoIsolation),
        sources: Default::default(),
        spend: Box::new(SpendFile),
        upstream: stafet_runner::upstream_client(&[], &[]).unwrap(),
    }
}

/// A runner for `board`, signed in as [`ACCOUNT`].
pub fn runner(board: &Board, cfg: RunnerConfig, parts: Parts) -> Arc<Runner> {
    let client = Client::builder(board.fake.url())
        .credential(StaticToken::new("stf_a_account"))
        .build()
        .unwrap();
    Runner::new(cfg, client, parts).unwrap()
}

/// Claims once and runs that claim to its end.
pub async fn run_one(rt: &Arc<Runner>) -> Ended {
    let req = stafet_client::proto::api::tasks::ClaimRequest {
        agents: vec![AGENT.parse().unwrap()],
        ..Default::default()
    };
    let claim = rt.client().tasks().claim(&req).await.unwrap();
    stafet_runner::run_claim(rt.clone(), claim)
        .await
        .expect("a task was queued")
}

/// A shell command line as an agent's command.
pub fn sh(script: &str) -> Vec<String> {
    vec!["/bin/sh".into(), "-c".into(), script.into()]
}

pub fn alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

/// Pids written one per line to `file`.
pub fn pids(file: &Path) -> Vec<i32> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}
