//! Renewing an attempt's lease at a third of its length, apart from the
//! supervisor, so a slow or failing renewal never delays the decision to
//! stop the process.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use stafet_client::Client;
use stafet_proto::{
    Id,
    api::{secrets::UsesRequest, tasks::RenewRequest},
};
use tokio::sync::mpsc;

use crate::{Runner, proxy::UseLog};

pub enum Renewal {
    /// A renewal sent at this instant was answered.
    Renewed(Instant),
    /// The claim is over: the board refused the renewal.
    Lost(String),
}

pub async fn renew_loop(
    client: Client,
    task: Id,
    lease: Duration,
    rt: Arc<Runner>,
    home: PathBuf,
    uses: Option<UseLog>,
    tx: mpsc::Sender<Renewal>,
) {
    let every = lease / 3;
    let mut next = Instant::now() + every;
    loop {
        tokio::time::sleep_until(next.into()).await;
        let sent = Instant::now();
        let req = RenewRequest {
            spent_usd: rt.parts.spend.spent(&home),
            ..Default::default()
        };
        match client.tasks().renew(&task, &req).await {
            Ok(_) => {
                let _ = tx.send(Renewal::Renewed(sent)).await;
                next = sent + every;
                // With each renewal, so a runner that dies mid-attempt
                // loses at most a third of a lease of the audit.
                if let Some(u) = &uses {
                    report_uses(&rt.board, task, u).await;
                }
            }
            Err(e) if e.is_transient() => {
                tracing::debug!(error = %e, "renewal did not get through; trying again");
                next = Instant::now() + (every / 4).max(Duration::from_millis(100));
            }
            // `stale_claim` is how the board says stop; any other refusal
            // is as final, since the runner cannot fix it by waiting.
            Err(e) => {
                let _ = tx
                    .send(Renewal::Lost(format!("renewal refused: {e}")))
                    .await;
                return;
            }
        }
    }
}

/// Sends the proxy's uses since the last report to the board's audit. What
/// could not be sent is kept for the next report.
pub async fn report_uses(board: &Client, task: Id, log: &UseLog) {
    for (name, taken) in log.take() {
        if taken.is_empty() {
            continue;
        }
        let req = UsesRequest {
            task,
            uses: taken.uses.clone(),
            skipped: taken.skipped,
        };
        if let Err(e) = board.secrets().uses(&name, &req).await {
            tracing::warn!(secret = %name, error = %e, "could not report the proxy's requests");
            if e.is_transient() {
                log.put_back(&name, taken);
            }
        }
    }
}
