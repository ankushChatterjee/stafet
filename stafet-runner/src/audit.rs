//! The audit of credential use, kept off the proxy's path. The proxy
//! hands each request it saw to [`Audit::record`], which only queues it;
//! a task sends the queue to the board in batches, and an attempt flushes
//! what is left when it ends. The board stamps each row with its own
//! clock when the batch arrives.
//!
//! What can be lost: if the runner dies, the entries still queued, which
//! is at most a few seconds of use, or all of those the board could not be
//! reached to take. Past [`MAX_QUEUE`] waiting entries the newest are
//! dropped and counted in the log, so a board that is down cannot grow the
//! runner's memory without end. A compromised runner can misreport.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use stafet_client::Client;
use stafet_proto::{
    Id,
    api::credentials::{MAX_USES_PER_REPORT, ReportUses, ReportedUse},
};
use tokio::sync::{Notify, watch};

/// Entries waiting for the board, at most.
pub const MAX_QUEUE: usize = 10_000;
/// How long an entry waits for company before a batch is sent.
const EVERY: Duration = Duration::from_secs(2);

pub struct Audit {
    board: Client,
    queue: Mutex<VecDeque<(Id, ReportedUse)>>,
    dropped: AtomicU64,
    wake: Notify,
    /// One sender at a time, so batches keep their order.
    sending: tokio::sync::Mutex<()>,
}

impl Audit {
    pub fn new(board: Client) -> Arc<Self> {
        Arc::new(Self {
            board,
            queue: Mutex::default(),
            dropped: AtomicU64::new(0),
            wake: Notify::new(),
            sending: tokio::sync::Mutex::new(()),
        })
    }

    /// Queues one use of a session's attempt. Never waits.
    pub fn record(&self, session: Id, u: ReportedUse) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= MAX_QUEUE {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        q.push_back((session, u));
        if q.len() >= MAX_USES_PER_REPORT {
            self.wake.notify_one();
        }
    }

    /// Entries waiting.
    pub fn queued(&self) -> usize {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// The next batch: the oldest entries that share a session.
    fn take(&self) -> Option<(Id, Vec<ReportedUse>)> {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let session = q.front()?.0;
        let mut batch = vec![];
        while batch.len() < MAX_USES_PER_REPORT && q.front().is_some_and(|(s, _)| *s == session) {
            batch.extend(q.pop_front().map(|(_, u)| u));
        }
        Some((session, batch))
    }

    fn put_back(&self, session: Id, batch: Vec<ReportedUse>) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        for u in batch.into_iter().rev() {
            q.push_front((session, u));
        }
    }

    /// Sends everything queued. Stops at the first batch the board could
    /// not take for now; the next flush tries it again, first.
    pub async fn flush(&self) {
        let _one = self.sending.lock().await;
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        if dropped > 0 {
            tracing::warn!(
                dropped,
                "credential uses were not reported: the queue was full"
            );
        }
        while let Some((session, uses)) = self.take() {
            let n = uses.len();
            let req = ReportUses { session, uses };
            match self.board.credentials().report(&req).await {
                Ok(_) => {}
                Err(e) if e.is_transient() => {
                    tracing::warn!(error = %e, "could not report credential use; will retry");
                    self.put_back(session, req.uses);
                    return;
                }
                // Refused, as for a session that is not the account's:
                // trying again cannot change it.
                Err(e) => {
                    tracing::warn!(error = %e, uses = n, "credential use was refused by the board")
                }
            }
        }
    }

    /// Flushes every couple of seconds, and when a batch fills, until
    /// `stop` turns true; then once more.
    pub async fn run(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(EVERY) => {}
                _ = self.wake.notified() => {}
                _ = stop.wait_for(|v| *v) => break,
            }
            self.flush().await;
        }
        self.flush().await;
    }
}
