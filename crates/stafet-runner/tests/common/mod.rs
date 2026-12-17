//! A scripted board for the runner's tests, on the client's fake: it hands
//! out queued claims, renews or refuses as told, checks the runner's
//! signatures, and records how each task was settled.

#![allow(dead_code)]

pub mod upstream;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use stafet_client::{
    KeyCredential,
    fake::{FakeBoard, Recorded, Reply},
    proto::{
        ErrorCode, Id, IdKind, Principal,
        api::{identity::TokenRequest, secrets::ReleaseRequest},
    },
};
use stafet_crypto::mldsa::{Payload, PublicKey, SigningKey};
use stafet_runner::{
    Ended, Parts, Runner, RunnerConfig, isolation::NoIsolation, package::DirSource,
    spend::SpendFile,
};

pub const RUNNER: &str = "runner:test";
pub const AGENT: &str = "agent:web/fixer";
const SINCE: &str = "2026-12-17T08:00:00Z";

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
    secrets: HashMap<String, (String, Value)>,
    uses: Vec<(String, Value)>,
    tokens: HashMap<String, String>,
    /// Claims asked for.
    claims: usize,
    /// How long a claim with nothing queued holds; 100 ms unless set.
    idle: Option<Duration>,
    /// How long a granted claim's answer takes to arrive.
    late: Duration,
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
        "holder": {"agent": AGENT, "via": RUNNER, "epoch": 1, "since": SINCE, "lease_until": until},
        "epoch": 1, "attempts": 1, "max_attempts": 3, "tried": [], "needs": [],
        "deadline": null, "due": null, "check": check.map(|c| json!({"command": c})),
        "budget_usd": null, "spent_usd": 0.0, "hold": null, "outcome": null,
        "created_at": SINCE, "updated_at": SINCE
    })
}

/// An agent whose run is `command`, with `secrets` declared.
pub fn agent_json(command: &[&str], secrets: Value) -> Value {
    json!({
        "name": AGENT, "owner": "team:web", "card": {"description": "fixes"},
        "takes_from": [], "limits": {"concurrent": 1},
        "run": {"command": command, "secrets": secrets},
        "source": null, "version": 1, "online": true, "claimed": 1, "updated_at": SINCE
    })
}

pub fn new_id() -> String {
    Id::new(IdKind::Message).to_string()
}

impl Board {
    pub async fn start(key: &SigningKey) -> Self {
        let fake = FakeBoard::start().await;
        let st = Arc::new(Mutex::new(St {
            renew: Some(Renew::Ok),
            ..Default::default()
        }));
        let public = key.public_key();
        let url = fake.url();

        fake.on("POST", "/auth/challenge", |_| {
            Reply::ok(
                &json!({"nonce": format!("stf_n_{}", fastrand::u64(..)), "expires_at": SINCE}),
            )
        });
        let (pk, u) = (public.clone(), url.clone());
        fake.on("POST", "/auth/token", move |r| auth(r, &pk, &u));

        let s = st.clone();
        fake.on("POST", "/tasks/*", move |r| task_action(&s, r));
        // After `/tasks/*`, so it wins for this path.
        let s = st.clone();
        fake.on("POST", "/tasks/claim", move |_| {
            let mut st = s.lock().unwrap();
            st.claims += 1;
            if st.queue.is_empty() {
                let idle = st.idle.unwrap_or(Duration::from_millis(100));
                return Reply::ok(&json!({"task": null})).after(idle);
            }
            let (task, agent) = st.queue.remove(0);
            let id = task["id"].as_str().unwrap().to_owned();
            let token = format!("stf_t_{}", fastrand::u64(..));
            st.tokens.insert(token.clone(), id.clone());
            st.tasks.insert(id, task.clone());
            Reply::ok(&json!({"task": task, "token": token, "agent": agent})).after(st.late)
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

        let (s, pk, u) = (st.clone(), public, url);
        fake.on("POST", "/secrets/*", move |r| secret_action(&s, r, &pk, &u));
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

    pub fn claims(&self) -> usize {
        self.st.lock().unwrap().claims
    }

    pub fn set_renew(&self, r: Renew) {
        self.st.lock().unwrap().renew = Some(r);
    }

    pub fn add_secret(&self, name: &str, value: &str, limits: Value) {
        self.st
            .lock()
            .unwrap()
            .secrets
            .insert(name.into(), (value.into(), limits));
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

    pub fn uses(&self) -> Vec<(String, Value)> {
        self.st.lock().unwrap().uses.clone()
    }
}

fn auth(r: &Recorded, public: &PublicKey, url: &str) -> Reply {
    let TokenRequest::Key {
        principal,
        nonce,
        signature,
    } = r.json()
    else {
        return Reply::error(ErrorCode::Invalid, "key only");
    };
    let payload = Payload::of("stafet-auth-v1", &[url, &principal.to_string(), &nonce]).unwrap();
    let sig = URL_SAFE_NO_PAD.decode(signature).unwrap_or_default();
    if principal.to_string() != RUNNER || public.verify(&payload, &sig).is_err() {
        return Reply::error(ErrorCode::Unauthenticated, "bad signature");
    }
    Reply::ok(&json!({"access_token": "stf_a_runner", "expires_in": 300, "principal": RUNNER}))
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

fn secret_action(s: &Mutex<St>, r: &Recorded, public: &PublicKey, url: &str) -> Reply {
    let mut parts = r.path.trim_start_matches("/secrets/").split('/');
    let (name, action) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let mut st = s.lock().unwrap();
    if action == "uses" {
        st.uses.push((name.into(), r.json()));
        return Reply::ok(&json!({}));
    }
    let req: ReleaseRequest = r.json();
    let wire = |v: Value| v.as_str().unwrap().to_owned();
    let (mode, iso) = (
        wire(serde_json::to_value(req.mode).unwrap()),
        wire(serde_json::to_value(req.isolation).unwrap()),
    );
    let fields = [
        url,
        RUNNER,
        name,
        &req.task.to_string(),
        "1",
        &mode,
        &iso,
        &req.nonce,
    ];
    let payload = Payload::of("stafet-release-v1", &fields).unwrap();
    let sig = URL_SAFE_NO_PAD.decode(&req.signature).unwrap_or_default();
    if public.verify(&payload, &sig).is_err() || r.bearer() != Some("stf_a_runner") {
        return Reply::error(ErrorCode::Forbidden, "bad release signature");
    }
    match st.secrets.get(name) {
        Some((v, limits)) => Reply::ok(&json!({"value": v, "version": 1, "limits": limits})),
        None => Reply::error(ErrorCode::NotFound, "no secret"),
    }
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

    pub fn config(&self, url: &str, extra: &str) -> RunnerConfig {
        let yaml = format!(
            "name: {RUNNER}\nurl: {url}\nagents: [{AGENT}]\nstate_dir: {}\nwork_dir: {}\n{extra}",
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
        local_secrets: Default::default(),
        spend: Box::new(SpendFile),
        upstream: stafet_runner::upstream_client(&[], &[]).unwrap(),
    }
}

pub fn runner(cfg: RunnerConfig, key: SigningKey, parts: Parts) -> Arc<Runner> {
    let principal: Principal = RUNNER.parse().unwrap();
    Runner::new(cfg, KeyCredential::new(principal, key), parts).unwrap()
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
