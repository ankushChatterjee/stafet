//! Runs scenarios against a server: those that may share it in parallel,
//! then each that must run alone, each under a time limit, and reports
//! pass, fail or skip for each.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{FutureExt, StreamExt};
use stafet_client::Client;

use crate::{
    Need, Scenario,
    check::Failure,
    world::{Shared, World},
};

/// How a run goes.
#[derive(Debug, Clone)]
pub struct Options {
    /// Only scenarios whose name contains one of these; all when empty.
    pub only: Vec<String>,
    /// Scenarios at once.
    pub jobs: usize,
    /// Whether scenarios may act as `agent:inbox` (no helper runs one).
    pub inbox: bool,
    /// Longest one scenario may take.
    pub timeout: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            only: vec![],
            jobs: 8,
            inbox: false,
            timeout: Duration::from_secs(90),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    Pass,
    Fail(Failure),
    Skip { reason: String },
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ScenarioResult {
    pub name: String,
    pub promise: String,
    #[serde(flatten)]
    pub outcome: Outcome,
    pub ms: u64,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Report {
    /// The prefix of every channel and name this run made: `cf/<run>`.
    pub run: String,
    pub lease_secs: u64,
    pub scenarios: Vec<ScenarioResult>,
}

impl Report {
    fn count(&self, f: impl Fn(&Outcome) -> bool) -> usize {
        self.scenarios.iter().filter(|r| f(&r.outcome)).count()
    }
    pub fn passed(&self) -> usize {
        self.count(|o| *o == Outcome::Pass)
    }
    pub fn failed(&self) -> usize {
        self.count(|o| matches!(o, Outcome::Fail(_)))
    }
    pub fn skipped(&self) -> usize {
        self.count(|o| matches!(o, Outcome::Skip { .. }))
    }
}

/// Why `s` cannot run here, if it cannot.
fn skip_reason(s: &Scenario, opts: &Options, lease: u64) -> Option<String> {
    for n in &s.needs {
        match n {
            Need::ShortLease if lease > 10 => {
                return Some(format!(
                    "the server's lease is {lease} s; it needs one of 10 s or less"
                ));
            }
            Need::Inbox if !opts.inbox => {
                return Some("acts as agent:inbox; pass --inbox where no helper runs one".into());
            }
            _ => {}
        }
    }
    None
}

async fn one(s: Scenario, shared: Arc<Shared>, opts: Options, lease: u64) -> ScenarioResult {
    let started = Instant::now();
    let outcome = match skip_reason(&s, &opts, lease) {
        Some(reason) => Outcome::Skip { reason },
        None => {
            let w = World::scoped(shared, &s.name);
            // A panic in a scenario is its failure, not the run's.
            let fut = std::panic::AssertUnwindSafe((s.run)(w)).catch_unwind();
            match tokio::time::timeout(opts.timeout, fut).await {
                Ok(Ok(Ok(()))) => Outcome::Pass,
                Ok(Ok(Err(f))) => Outcome::Fail(f),
                Ok(Err(_)) => Outcome::Fail(Failure {
                    expected: "to finish".into(),
                    got: "the scenario panicked".into(),
                }),
                Err(_) => Outcome::Fail(Failure {
                    expected: format!("to finish within {:?}", opts.timeout),
                    got: "still running".into(),
                }),
            }
        }
    };
    ScenarioResult {
        name: s.name,
        promise: s.promise,
        outcome,
        ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    }
}

/// Runs `scenarios` against the server `admin` reaches, as `admin`, a
/// member of `team:admin`. Err only when the run cannot start.
pub async fn run(admin: Client, scenarios: Vec<Scenario>, opts: Options) -> Result<Report, String> {
    let shared = Shared::open(admin).await?;
    let lease = World::scoped(shared.clone(), "lease").lease_secs();
    let chosen: Vec<Scenario> = scenarios
        .into_iter()
        .filter(|s| opts.only.is_empty() || opts.only.iter().any(|o| s.name.contains(o)))
        .collect();
    let (alone, shared_ok): (Vec<_>, Vec<_>) = chosen
        .iter()
        .cloned()
        .partition(|s| s.needs.contains(&Need::Alone));
    let mut results: Vec<ScenarioResult> = futures::stream::iter(shared_ok)
        .map(|s| one(s, shared.clone(), opts.clone(), lease))
        .buffer_unordered(opts.jobs.max(1))
        .collect()
        .await;
    for s in alone {
        results.push(one(s, shared.clone(), opts.clone(), lease).await);
    }
    shared.cleanup().await;
    let order = |name: &str| chosen.iter().position(|s| s.name == name);
    results.sort_by_key(|r| order(&r.name));
    Ok(Report {
        run: format!("cf/{}", shared.run()),
        lease_secs: lease,
        scenarios: results,
    })
}
