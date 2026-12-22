//! What the load experiments (E3, E19) share: ten agents that take one
//! account's tasks, tasks posted at a fixed rate to claimers that wait, and
//! what the processes used meanwhile.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    api::{Answer, Api},
    board::{ADMIN, Board, Options},
    run_dir,
    stats::percentile,
};

pub const AGENTS: usize = 10;

pub struct Setup {
    pub board: Board,
    /// The API key of each agent.
    pub agents: Vec<Api>,
    pub dir: PathBuf,
}

pub fn ok(r: Result<Answer, String>) -> Value {
    let a = r.expect("a setup request");
    assert!(a.ok(), "setup: {} {}", a.status, a.body);
    a.body
}

/// `--before`: the server under test is from before the identity rework,
/// where an agent takes nothing it does not list.
pub fn before_rework() -> bool {
    std::env::args().any(|a| a == "--before")
}

/// A board with `agent:load/a0` to `a9`, owned by the account that posts
/// the tasks. That is all an agent needs to take them since the rework; a
/// server from before it is told so with `takes_from`.
pub async fn setup(name: &str, copies: usize, env: &[(&str, String)]) -> Setup {
    let dir = run_dir(name);
    let board = Board::start(
        &dir,
        Options {
            copies,
            env,
            max_connections: 300,
            through_relay: false,
        },
    )
    .await;
    let a = &board.admin;
    ok(a.put("/teams/load", &json!({"members": [ADMIN]})).await);
    let takes: &[&str] = if before_rework() { &[ADMIN] } else { &[] };
    let mut agents = vec![];
    for i in 0..AGENTS {
        let name = format!("agent:load/a{i}");
        ok(a.put(
            &format!("/agents/{name}"),
            &json!({"owner": ADMIN, "card": {"description": "load", "skills": []},
                    "takes_from": takes, "limits": {"concurrent": 1000}}),
        )
        .await);
        agents.push(a.with_token(&board.key(&name).await));
    }
    Setup { board, agents, dir }
}

pub async fn teardown(mut s: Setup) {
    s.board.stop().await;
    if std::env::var_os("E3_KEEP").is_some() {
        eprintln!("kept  {}", s.dir.display());
        return;
    }
    s.board.pg.destroy();
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// One rate for `secs`: latencies from post answered to claim answered,
/// and lifecycles completed.
pub struct RateResult {
    pub lat: Vec<f64>,
    pub completed: u64,
    pub posted: u64,
    pub errors: u64,
}

impl RateResult {
    pub fn json(&self, secs: u64) -> Value {
        json!({
            "p50": percentile(&self.lat, 50.0), "p95": percentile(&self.lat, 95.0),
            "p99": percentile(&self.lat, 99.0), "per_s": self.completed as f64 / secs as f64,
            "posted": self.posted, "claimed": self.lat.len(), "errors": self.errors,
        })
    }
}

/// Posts tasks for the agents in turn, over `channels` in turn, at `rate`
/// a second, to `claimers` that wait, claim and complete at once.
pub async fn one_rate(
    s: &Setup,
    channels: &[String],
    rate: u32,
    secs: u64,
    claimers: usize,
) -> RateResult {
    let posted_at: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let claimed_at: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let completed = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let mut tasks = vec![];
    for c in 0..claimers {
        let api = s.agents[c % AGENTS].clone();
        let (claimed_at, completed, errors, stop) = (
            claimed_at.clone(),
            completed.clone(),
            errors.clone(),
            stop.clone(),
        );
        tasks.push(tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                let r = api.post("/tasks/claim", &json!({"wait": 2})).await;
                let Ok(r) = r else {
                    errors.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                if !r.ok() {
                    errors.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                let Some(id) = r.body["task"]["id"].as_str() else {
                    continue;
                };
                claimed_at
                    .lock()
                    .unwrap()
                    .insert(id.to_owned(), Instant::now());
                let token = r.body["token"].as_str().unwrap_or("");
                let done = api
                    .with_token(token)
                    .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                    .await;
                if done.is_ok_and(|d| d.ok()) {
                    completed.fetch_add(1, Ordering::Relaxed);
                } else {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let admin = s.board.admin.clone();
    let every = Duration::from_secs_f64(1.0 / f64::from(rate));
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
    let began = Instant::now();
    let mut n = 0usize;
    let mut posts = vec![];
    while began.elapsed() < Duration::from_secs(secs) {
        tick.tick().await;
        let (admin, posted_at, errors) = (admin.clone(), posted_at.clone(), errors.clone());
        let channel = channels[n % channels.len()].clone();
        let i = n;
        posts.push(tokio::spawn(async move {
            let body = json!({"channel": channel, "text": format!("t{i}"),
                              "for": format!("agent:load/a{}", i % AGENTS)});
            match admin.post("/tasks", &body).await {
                Ok(a) if a.ok() => {
                    let at = Instant::now();
                    if let Some(id) = a.body["id"].as_str() {
                        posted_at.lock().unwrap().insert(id.to_owned(), at);
                    }
                }
                _ => {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
        n += 1;
    }
    for p in posts {
        let _ = p.await;
    }
    // What finished in the window; then let the last ones be claimed.
    let done_in_window = completed.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(3)).await;
    stop.store(true, Ordering::Relaxed);
    for t in tasks {
        let _ = t.await;
    }
    let posted_at = posted_at.lock().unwrap();
    let claimed_at = claimed_at.lock().unwrap();
    let lat = posted_at
        .iter()
        .filter_map(|(id, p)| {
            let c = claimed_at.get(id)?;
            Some(c.saturating_duration_since(*p).as_secs_f64())
        })
        .collect();
    RateResult {
        lat,
        completed: done_in_window,
        posted: posted_at.len() as u64,
        errors: errors.load(Ordering::Relaxed),
    }
}

/// Transactions the cluster has finished.
pub fn xacts(s: &Setup) -> f64 {
    s.board
        .pg
        .psql(
            "postgres",
            "select sum(xact_commit + xact_rollback) from pg_stat_database",
        )
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

/// The machine's one-minute load average.
pub fn load_average() -> f64 {
    std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim_matches(|c: char| "{} \n".contains(c))
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(f64::NAN)
}
