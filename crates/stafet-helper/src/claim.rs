//! The claim loop: for a part that works tasks rather than following the
//! log. It claims what is assigned to its agent, keeps each claim's lease
//! renewed while the work runs, and works a few at once. Copies of it
//! share by claiming: the board gives each task to one of them.

use std::{sync::Arc, time::Duration};

use futures::future::BoxFuture;
use stafet_client::{Client, Retry, StaticToken};
use stafet_proto::{
    ErrorCode, Task,
    api::tasks::{ClaimRequest, RenewRequest},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// Seconds each claim long-polls.
const CLAIM_WAIT: u64 = 30;

/// A claimed task and a client that acts with its attempt token.
pub struct Claimed {
    pub task: Task,
    pub client: Client,
}

/// What works a claimed task. It should settle the task; if it does not,
/// the lease runs out and the board takes it back.
pub trait Worker: Send + Sync + 'static {
    /// The client that claims, as the worker's own agent.
    fn client(&self) -> &Client;
    fn work(&self, claim: Claimed) -> BoxFuture<'_, ()>;
}

/// Claims and works until `stop` fires, then waits for work in hand.
pub async fn run(w: Arc<dyn Worker>, concurrent: usize, stop: CancellationToken) {
    let slots = Arc::new(Semaphore::new(concurrent.max(1)));
    let backoff = Retry {
        max_delay: Duration::from_secs(60),
        ..Retry::default()
    };
    let mut fails = 0;
    let mut work = tokio::task::JoinSet::new();
    while !stop.is_cancelled() {
        let Ok(slot) = slots.clone().acquire_owned().await else {
            break;
        };
        let req = ClaimRequest {
            wait: Some(CLAIM_WAIT),
            ..ClaimRequest::default()
        };
        let tasks = w.client().tasks();
        let r = tokio::select! {
            r = tasks.claim(&req) => r,
            () = stop.cancelled() => break,
        };
        match r {
            Ok(r) => {
                fails = 0;
                let (Some(task), Some(token)) = (r.task, r.token) else {
                    continue;
                };
                let client = w
                    .client()
                    .with_credential(Arc::new(StaticToken::from(token)));
                let w = w.clone();
                work.spawn(async move {
                    let renewing = renew(&client, &task);
                    let job = w.work(Claimed {
                        task: task.clone(),
                        client: client.clone(),
                    });
                    tokio::select! {
                        () = job => {}
                        () = renewing => {}
                    }
                    drop(slot);
                });
            }
            Err(e) => {
                fails += 1;
                tracing::warn!(error = %e, "claiming");
                tokio::select! {
                    () = tokio::time::sleep(backoff.delay(fails)) => {}
                    () = stop.cancelled() => break,
                }
            }
        }
        while work.try_join_next().is_some() {}
    }
    while work.join_next().await.is_some() {}
}

/// Renews every third of the lease, by this process's monotonic clock
/// measured from the board's own times. Ends when the claim is over,
/// which stops the work.
async fn renew(c: &Client, t: &Task) {
    let lease = t
        .holder
        .as_ref()
        .and_then(|h| Some(h.lease_until?.get() - h.since.get()))
        .and_then(|d| u64::try_from(d.whole_milliseconds()).ok())
        .map_or(Duration::from_secs(60), Duration::from_millis);
    loop {
        tokio::time::sleep(lease / 3).await;
        match c.tasks().renew(&t.id, &RenewRequest::default()).await {
            Ok(_) => {}
            // Over: whatever is left of the work could not write anyway.
            Err(e) if e.code() == Some(ErrorCode::StaleClaim) => return,
            Err(e) => tracing::warn!(task = %t.id, error = %e, "renewing"),
        }
    }
}
