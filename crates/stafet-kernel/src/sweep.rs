//! Work found by time rather than by request. Every copy runs every sweep;
//! a sweep try-locks what it fires, so copies do not fire the same thing
//! twice and never wait on each other. There is no leader.

use std::{
    future::Future,
    hash::{BuildHasher, RandomState},
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use tokio::sync::Notify;

use crate::{Ctx, Result};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One kind of timed work, such as firing due task clocks.
pub trait Sweep: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    /// Fires what is due. Answers how many things it fired; a full batch
    /// makes it run again at once rather than at the next tick.
    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>>;

    /// Most it fires in one run, so one run never holds the pool long.
    fn batch(&self) -> usize {
        100
    }

    /// How often it runs when not kicked; `None` is the configured default.
    fn every(&self) -> Option<Duration> {
        None
    }
}

/// Wakes every sweep loop of this copy.
#[derive(Clone, Default)]
pub(crate) struct Kicks(Arc<Vec<Arc<Notify>>>);

impl Kicks {
    pub(crate) fn new(n: usize) -> Self {
        Self(Arc::new((0..n).map(|_| Arc::new(Notify::new())).collect()))
    }

    pub(crate) fn kick(&self) {
        for n in self.0.iter() {
            n.notify_one();
        }
    }

    pub(crate) fn get(&self, i: usize) -> Arc<Notify> {
        self.0[i].clone()
    }
}

const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Runs one sweep until shutdown: every `sweep_every`, give or take a
/// fifth so copies spread out, or at once when kicked. An error or a
/// panic is logged and backed off, never fatal.
pub(crate) async fn run(ctx: Ctx, sweep: Arc<dyn Sweep>, kick: Arc<Notify>) {
    let mut shutdown = ctx.shutdown_signal();
    let mut failures = 0u32;
    let mut again = false;
    loop {
        let pause = if failures > 0 {
            backoff(ctx.config().sweep_every, failures)
        } else if again {
            Duration::ZERO
        } else {
            jitter(sweep.every().unwrap_or(ctx.config().sweep_every))
        };
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = kick.notified(), if failures == 0 => {}
            _ = shutdown.wait() => return,
        }
        let (c, s) = (ctx.clone(), sweep.clone());
        // A task of its own, so a panic is caught rather than ending the loop.
        let outcome = tokio::spawn(async move { s.run(&c).await }).await;
        match outcome {
            Ok(Ok(fired)) => {
                failures = 0;
                again = fired >= sweep.batch();
            }
            Ok(Err(e)) => {
                failures = failures.saturating_add(1);
                tracing::warn!(sweep = sweep.name(), error = %e, failures, "sweep failed");
            }
            Err(e) => {
                failures = failures.saturating_add(1);
                tracing::error!(sweep = sweep.name(), error = %e, failures, "sweep panicked");
            }
        }
    }
}

fn backoff(base: Duration, failures: u32) -> Duration {
    base.saturating_mul(1 << failures.min(8)).min(MAX_BACKOFF)
}

/// `base`, plus or minus up to a fifth.
fn jitter(base: Duration) -> Duration {
    let r = RandomState::new().hash_one(0u8) % 1000;
    let span = base / 5;
    base - span + span.mul_f64(2.0 * r as f64 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_and_stops() {
        let b = Duration::from_millis(500);
        assert_eq!(backoff(b, 1), Duration::from_secs(1));
        assert_eq!(backoff(b, 2), Duration::from_secs(2));
        assert_eq!(backoff(b, 30), MAX_BACKOFF);
    }

    #[test]
    fn jitter_stays_near() {
        let b = Duration::from_millis(500);
        for _ in 0..100 {
            let j = jitter(b);
            assert!(j >= Duration::from_millis(400) && j <= Duration::from_millis(600));
        }
    }
}
