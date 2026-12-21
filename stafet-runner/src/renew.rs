//! Renewing an attempt's lease at a third of its length, apart from the
//! supervisor, so a slow or failing renewal never delays the decision to
//! stop the process.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use stafet_client::Client;
use stafet_proto::{Id, api::tasks::RenewRequest};
use tokio::sync::mpsc;

use crate::{Runner, proxy::Gate};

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
    gate: Option<Gate>,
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
                // The proxy serves a lease past the last renewal the board
                // answered, no longer.
                if let Some(g) = &gate {
                    g.extend(sent + lease);
                }
                let _ = tx.send(Renewal::Renewed(sent)).await;
                next = sent + every;
            }
            Err(e) if e.is_transient() => {
                tracing::debug!(error = %e, "renewal did not get through; trying again");
                next = Instant::now() + (every / 4).max(Duration::from_millis(100));
            }
            // `stale_claim` is how the board says stop; any other refusal
            // is as final, since the runner cannot fix it by waiting.
            Err(e) => {
                if let Some(g) = &gate {
                    g.shut();
                }
                let _ = tx
                    .send(Renewal::Lost(format!("renewal refused: {e}")))
                    .await;
                return;
            }
        }
    }
}
