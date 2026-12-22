//! The server framework. A feature is a module with migrations, routes and
//! sweeps; the kernel owns what is hard to get right once: transactions and
//! their lock order, the log and its cursor, waking, sweeping, auth,
//! idempotency and errors. See `docs/01_architecture.md`.

mod access;
mod app;
mod auth;
mod config;
mod ctx;
mod drain;
mod error;
mod extract;
mod idempotency;
pub mod keyring;
pub mod locks;
pub mod log;
mod migrate;
mod rate;
mod schema;
mod stop;
mod sweep;
mod tx;
mod waker;

use std::sync::Arc;

pub use access::{ADMIN_TEAM, Decision, Policy, load_rights};
pub use app::{App, Stopper};
pub use auth::{Accounts, Attempt, AttemptCheck, Caller, MaybeCaller, bearer, kind_name};
pub use config::Config;
pub use ctx::{Ctx, Shutdown};
pub use error::{Error, Result};
pub use extract::{Json, Path, Query, Write};
pub use idempotency::Idempotency;
pub use keyring::Keyring;
pub use log::{Actor, LogEvent, NewEvent};
pub use migrate::{Migration, fingerprint, migrate};
pub use stop::StopSignal;
pub use sweep::{BoxFuture, Sweep};
pub use tx::Tx;
pub use waker::{Touched, Wake, Waker};

/// One area of the server: its tables, its routes, its timed work.
pub trait Feature: Send + Sync + 'static {
    /// Unique, and stable: migrations are recorded under it.
    fn name(&self) -> &'static str;

    /// Numbered SQL, applied once, in order, under a lock. Only ever adds.
    fn migrations(&self) -> &'static [Migration];

    /// Routes under `/v1`.
    fn routes(&self) -> axum::Router<Ctx>;

    /// Routes outside `/v1`, such as `/.well-known/stafet`.
    fn root_routes(&self) -> axum::Router<Ctx> {
        axum::Router::new()
    }

    /// Work found by time rather than by request. Run by every copy.
    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> {
        vec![]
    }

    /// The check that an attempt token's claim is live. Only the feature
    /// that owns tasks supplies one.
    fn attempt_check(&self) -> Option<Arc<dyn AttemptCheck>> {
        None
    }

    /// Which account an agent or a hook acts for. Only the feature that
    /// owns agents supplies one.
    fn accounts(&self) -> Option<Arc<dyn Accounts>> {
        None
    }

    /// Runs once per start, after every migration.
    fn on_start<'a>(&'a self, _ctx: &'a Ctx) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}
