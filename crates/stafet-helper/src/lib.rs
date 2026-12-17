//! `stafet helper`: the board's clients that act on their own, each a
//! [`follower`] or a claim loop under its own identity.
//!
//! - the inbox ([`inbox`]) claims tasks assigned to `agent:inbox` and
//!   assigns each an owner;
//! - the feed ([`feed`]) links posts to the agents whose open tasks they
//!   change;
//! - the sender ([`sender`]) posts subscribed events to webhooks.
//!
//! [`run`] starts the parts a [`HelperConfig`] turns on. Each part signs in
//! as its own agent with its own token, and may be left out:
//!
//! ```yaml
//! url: https://stafet.example.com
//! state_dir: /var/lib/stafet-helper   # the sender's backoff state
//! notices: helper                     # where an event given up on is recorded
//! inbox:
//!   credential: { file: /etc/stafet/inbox.token }
//!   decider: { rules: /etc/stafet/rules.yaml }
//! feed:
//!   credential: { env: STAFET_FEED_TOKEN }
//!   decider: { command: [/usr/local/bin/decide], timeout: 120 }
//! sender:
//!   credential: { env: STAFET_SENDER_TOKEN }
//!   allow_private: false
//! ```

pub mod board;
pub mod claim;
pub mod config;
pub mod decider;
pub mod feed;
pub mod follower;
pub mod inbox;
pub mod sender;

use std::sync::Arc;

pub use config::HelperConfig;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Config(String),
    #[error(transparent)]
    Client(#[from] stafet_client::Error),
    #[error("{0}")]
    Part(String),
}

/// Runs every part the config turns on until `stop` fires, then lets each
/// finish what it is doing. A part that stops with an error stops the rest.
pub async fn run(config: HelperConfig, stop: CancellationToken) -> Result<(), Error> {
    let mut parts = tokio::task::JoinSet::new();
    if let Some(i) = config.inbox.as_ref().filter(|i| i.enabled) {
        let inbox = Arc::new(inbox::Inbox::new(config.client(&i.credential)?, i)?);
        let (n, s) = (i.concurrent, stop.clone());
        parts.spawn(async move {
            claim::run(inbox, n, s).await;
            Ok::<_, Error>(())
        });
    }
    if let Some(f) = config.feed.as_ref().filter(|f| f.enabled) {
        let fw = follower::Follow::new(config.client(&f.credential)?, config.notices.clone());
        let feed = Arc::new(feed::Feed::new(fw.client.clone(), f)?);
        let s = stop.clone();
        parts.spawn(async move { follower::run(fw, feed, s).await.map_err(Error::Part) });
    }
    if let Some(sc) = config.sender.as_ref().filter(|s| s.enabled) {
        let client = config.client(&sc.credential)?;
        let sender = sender::Sender::new(client, sc, &config)?;
        let s = stop.clone();
        parts.spawn(async move {
            sender.run(s).await;
            Ok(())
        });
    }
    if parts.is_empty() {
        return Err(Error::Config("every part is off".into()));
    }
    let mut first = Ok(());
    while let Some(r) = parts.join_next().await {
        let r = r.map_err(|e| Error::Part(e.to_string())).and_then(|r| r);
        if let Err(e) = r {
            tracing::error!(error = %e, "a part of the helper stopped");
            stop.cancel();
            if first.is_ok() {
                first = Err(e);
            }
        }
    }
    first
}
