//! What every handler and sweep gets: the pool, the configuration, the
//! waker, and the hooks features supply to each other through the kernel.

use std::sync::Arc;

use sqlx::{PgPool, Postgres, pool::PoolConnection};
use tokio::sync::watch;

use crate::{
    Config, Keyring, Result,
    auth::{Accounts, AttemptCheck},
    keyring,
    rate::Limiter,
    sweep::Kicks,
    waker::Waker,
};

#[derive(Clone)]
pub struct Ctx {
    inner: Arc<Inner>,
}

struct Inner {
    pool: PgPool,
    limiter: Limiter,
    config: Config,
    waker: Waker,
    kicks: Kicks,
    shutdown: watch::Receiver<bool>,
    attempt_check: Option<Arc<dyn AttemptCheck>>,
    accounts: Option<Arc<dyn Accounts>>,
    keyring: Option<Keyring>,
}

impl Ctx {
    pub(crate) fn new(
        pool: PgPool,
        config: Config,
        kicks: Kicks,
        shutdown: watch::Receiver<bool>,
        attempt_check: Option<Arc<dyn AttemptCheck>>,
        accounts: Option<Arc<dyn Accounts>>,
        keyring: Option<Keyring>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                pool,
                limiter: Limiter::new(&config),
                config,
                waker: Waker::new(),
                kicks,
                shutdown,
                attempt_check,
                accounts,
                keyring,
            }),
        }
    }

    pub fn pool(&self) -> &PgPool {
        &self.inner.pool
    }

    /// A connection for reads. Give it back (drop it) before waiting.
    pub async fn conn(&self) -> Result<PoolConnection<Postgres>> {
        Ok(self.inner.pool.acquire().await?)
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    pub(crate) fn limiter(&self) -> &Limiter {
        &self.inner.limiter
    }

    /// Counts `more` requests against an ID's rate, for one request that
    /// does the work of several, such as a batch.
    pub fn charge(&self, who: &stafet_proto::Principal, more: usize) {
        self.inner.limiter.charge(who, more);
    }

    /// The master keys, or a clear error for a copy started without them.
    pub fn keyring(&self) -> Result<&Keyring> {
        self.inner.keyring.as_ref().ok_or_else(keyring::missing)
    }

    pub fn waker(&self) -> &Waker {
        &self.inner.waker
    }

    /// Runs this copy's sweeps now rather than at their next tick.
    pub fn kick_sweeps(&self) {
        self.inner.kicks.kick();
    }

    pub(crate) fn attempt_check(&self) -> Option<&Arc<dyn AttemptCheck>> {
        self.inner.attempt_check.as_ref()
    }

    pub(crate) fn accounts(&self) -> Option<&Arc<dyn Accounts>> {
        self.inner.accounts.as_ref()
    }

    /// Resolves when the copy starts shutting down; long-polls and streams
    /// select on it so they end at once rather than at their deadline.
    pub fn shutdown_signal(&self) -> Shutdown {
        Shutdown(self.inner.shutdown.clone())
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.inner.shutdown.borrow()
    }
}

/// A copy's shutdown, as something to wait on.
#[derive(Clone)]
pub struct Shutdown(watch::Receiver<bool>);

impl Shutdown {
    pub async fn wait(&mut self) {
        // An error means the sender is gone, which is a shutdown too.
        let _ = self.0.wait_for(|down| *down).await;
    }
}
