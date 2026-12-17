//! How waiting requests learn that something changed. One task per copy
//! reads the log from where it last looked, every `poll_every` and right
//! after a local commit, and broadcasts what it saw. A wake is a hint: the
//! woken request reads the database again. Waiting holds no connection.

use std::{future::Future, sync::Arc, time::Duration};

use stafet_proto::ChannelPath;
use tokio::{
    sync::{Notify, broadcast},
    time::Instant,
};

use crate::{Ctx, Result, log};

/// What became visible in the log since the last wake.
#[derive(Debug, Default)]
pub struct Wake {
    pub touched: Vec<Touched>,
}

#[derive(Debug, Clone)]
pub struct Touched {
    pub channel: ChannelPath,
    pub kind: stafet_proto::EventKind,
    pub subject: String,
}

impl Wake {
    /// Whether any event was at or under `under` (`None`: anywhere).
    pub fn under(&self, under: Option<&ChannelPath>) -> bool {
        self.touched
            .iter()
            .any(|t| under.is_none_or(|u| u.covers(&t.channel)))
    }
}

#[derive(Clone)]
pub struct Waker {
    tx: broadcast::Sender<Arc<Wake>>,
    kick: Arc<Notify>,
}

/// Wakes are small and frequent; a waiter that falls this far behind just
/// checks again.
const CAPACITY: usize = 256;
const BATCH: i64 = 10_000;

impl Waker {
    pub(crate) fn new() -> Self {
        Self {
            tx: broadcast::channel(CAPACITY).0,
            kick: Arc::new(Notify::new()),
        }
    }

    /// Look now rather than at the next tick. Kicks coalesce.
    pub fn kick(&self) {
        self.kick.notify_one();
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Wake>> {
        self.tx.subscribe()
    }

    /// The poll loop. Ends when the copy shuts down.
    pub(crate) async fn run(self, ctx: Ctx) {
        let mut shutdown = ctx.shutdown_signal();
        let mut cursor = loop {
            match start(&ctx).await {
                Ok(c) => break c,
                Err(e) => {
                    tracing::warn!(error = %e, "waker cannot start; retrying");
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                        _ = shutdown.wait() => return,
                    }
                }
            }
        };
        loop {
            tokio::select! {
                _ = tokio::time::sleep(ctx.config().poll_every) => {}
                _ = self.kick.notified() => {}
                _ = shutdown.wait() => return,
            }
            match self.poll(&ctx, cursor).await {
                Ok(next) => cursor = next,
                Err(e) => tracing::warn!(error = %e, "waker poll failed"),
            }
        }
    }

    async fn poll(
        &self,
        ctx: &Ctx,
        mut cursor: stafet_proto::Cursor,
    ) -> Result<stafet_proto::Cursor> {
        let mut conn = ctx.pool().acquire().await?;
        let mut touched = Vec::new();
        loop {
            let page = log::read(&mut conn, cursor, &log::Filter::default(), BATCH).await?;
            let full = page.events.len() as i64 >= BATCH;
            touched.extend(page.events.into_iter().map(|e| Touched {
                channel: e.channel,
                kind: e.kind,
                subject: e.subject,
            }));
            cursor = page.next;
            if !full {
                break;
            }
        }
        if !touched.is_empty() {
            // No receivers is fine: nobody is waiting.
            let _ = self.tx.send(Arc::new(Wake { touched }));
        }
        Ok(cursor)
    }
}

async fn start(ctx: &Ctx) -> Result<stafet_proto::Cursor> {
    let mut conn = ctx.pool().acquire().await?;
    log::end(&mut conn).await
}

impl Ctx {
    /// Runs `check` until it answers `Some`, waiting between tries for a
    /// wake that `interested` cares about. Gives `None` at `deadline` or
    /// when the copy shuts down. It subscribes before the first check, so
    /// a change between a check and the wait is never missed.
    pub async fn wait_until<T, F, Fut>(
        &self,
        deadline: Instant,
        interested: impl Fn(&Wake) -> bool,
        mut check: F,
    ) -> Result<Option<T>>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<Option<T>>>,
    {
        let mut wakes = self.waker().subscribe();
        let mut shutdown = self.shutdown_signal();
        loop {
            if let Some(found) = check().await? {
                return Ok(Some(found));
            }
            loop {
                tokio::select! {
                    w = wakes.recv() => match w {
                        Ok(w) if interested(&w) => break,
                        Ok(_) => {}
                        // Missed some: one of them may have mattered.
                        Err(broadcast::error::RecvError::Lagged(_)) => break,
                        Err(broadcast::error::RecvError::Closed) => return Ok(None),
                    },
                    _ = tokio::time::sleep_until(deadline) => return Ok(None),
                    _ = shutdown.wait() => return Ok(None),
                }
            }
        }
    }
}
