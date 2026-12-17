//! The black-box conformance suite (`docs/16_testing.md`).
//!
//! A [`Scenario`] checks one promise of the docs against a running server,
//! through `stafet-client`, or raw HTTP where malformed input is the point.
//! It gets a [`World`]: fresh channels, callers and clocks settings, all
//! named after the run, so nothing it leaves breaks the next one. Adding a
//! scenario is writing one async function and listing it in
//! `scenarios::all`. [`run`] runs them against any URL with an admin
//! credential, in parallel where safe.
//!
//! The [`oracle`] runs random task sequences on Stafet and on Vercel's
//! board and compares what each answers.

mod check;
pub mod oracle;
mod raw;
mod routes;
mod run;
mod scenarios;
mod world;

use std::{fmt, sync::Arc};

use futures::future::BoxFuture;

pub use check::{Check, Failure};
pub use raw::{Body, Raw, Resp};
pub use run::{Options, Outcome, Report, ScenarioResult, run};
pub use world::{Actor, World};

/// What a scenario needs from the server or the run, beyond the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    /// A lease short enough to wait out: the server's is read from a claim.
    ShortLease,
    /// Acts as `agent:inbox`, which a running helper would race for.
    Inbox,
    /// Runs with nothing else running, because it measures time.
    Alone,
}

impl fmt::Display for Need {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ShortLease => "short_lease",
            Self::Inbox => "inbox",
            Self::Alone => "alone",
        })
    }
}

type RunFn = Arc<dyn Fn(World) -> BoxFuture<'static, Check> + Send + Sync>;

/// One promise of the docs, and the function that checks it.
#[derive(Clone)]
pub struct Scenario {
    pub name: String,
    /// The doc and rule it checks: `docs/04 rule 1: claiming raises the epoch`.
    pub promise: String,
    pub needs: Vec<Need>,
    run: RunFn,
}

impl Scenario {
    pub fn new<F, Fut>(
        name: impl Into<String>,
        promise: impl Into<String>,
        needs: &[Need],
        f: F,
    ) -> Self
    where
        F: Fn(World) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Check> + Send + 'static,
    {
        Self {
            name: name.into(),
            promise: promise.into(),
            needs: needs.to_vec(),
            run: Arc::new(move |w| Box::pin(f(w))),
        }
    }
}

impl fmt::Debug for Scenario {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scenario")
            .field("name", &self.name)
            .finish()
    }
}

/// Every scenario, in the order they are reported.
pub fn scenarios() -> Vec<Scenario> {
    scenarios::all()
}
