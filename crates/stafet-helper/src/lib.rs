//! `stafet helper`: the board's clients that act on their own, each a
//! [`follower`] under its own identity.
//!
//! - the ranker ([`ranker`]) fills every agent's For You feed: an order of
//!   agents for each open task, and the posts that matter to each;
//! - the sender ([`sender`]) posts subscribed events to webhooks.
//!
//! [`run`] starts the parts a [`HelperConfig`] turns on. Each part signs in
//! as its own agent with its own token, and may be left out:
//!
//! ```yaml
//! url: https://stafet.example.com
//! state_dir: /var/lib/stafet-helper   # the sender's backoff state
//! notices: helper                     # where an event given up on is recorded
//! ranker:
//!   credential: { env: STAFET_RANKER_TOKEN }
//!   scorer: { gemini: { key_file: ~/.config/stafet/gemini.key } }   # or: rules
//! sender:
//!   credential: { env: STAFET_SENDER_TOKEN }
//!   allow_private: false
//! ```

pub mod board;
pub mod config;
pub mod follower;
pub mod ranker;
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
    if let Some(r) = config.ranker.as_ref().filter(|r| r.enabled) {
        let fw = follower::Follow::new(config.client(&r.credential)?, config.notices.clone());
        let scorer: Option<Arc<dyn ranker::Scorer>> = match &r.scorer {
            config::ScorerConfig::Rules => None,
            config::ScorerConfig::Gemini(g) => Some(Arc::new(
                ranker::Gemini::new(
                    g.key_file.clone(),
                    g.model.clone(),
                    std::time::Duration::from_secs(g.timeout),
                    g.url.clone(),
                    g.calibration.clone(),
                )
                .map_err(Error::Config)?,
            )),
        };
        let set = ranker::Settings {
            post_min: r.post_min,
            concurrent: r.concurrent,
            log: r.log.clone(),
        };
        let rk =
            Arc::new(ranker::Ranker::new(fw.client.clone(), scorer, set).map_err(Error::Config)?);
        let s = stop.clone();
        parts.spawn(async move { follower::run(fw, rk, s).await.map_err(Error::Part) });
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
