//! The ranker inside `stafet serve`: it routes by rules, with no model, no
//! key and nothing to set up. It is the same client of the board that
//! `stafet helper` runs, over a loopback address, with short tokens this
//! copy mints for it.

use std::{net::SocketAddr, sync::Arc};

use futures::future::BoxFuture;
use stafet_client::{Client, Credential};
use stafet_helper::{follower, ranker};
use stafet_kernel::{App, Ctx};
use stafet_proto::api::Redacted;
use stafet_server::access::tokens::{self, Mint, TokenKind};
use tokio::{sync::Mutex, time::Instant};
use tokio_util::sync::CancellationToken;

use crate::fail::{Fail, Result};

/// How long a token of the ranker lasts. It gets a new one half-way.
const TOKEN_SECS: u64 = 3600;

/// Whether this copy runs it: yes, unless `STAFET_RANKER=off`, for a board
/// whose `stafet helper` scores with a model.
pub fn wanted() -> Result<bool> {
    match std::env::var("STAFET_RANKER").as_deref() {
        Err(_) | Ok("" | "on") => Ok(true),
        Ok("off") => Ok(false),
        Ok(v) => Err(Fail::misuse(format!("STAFET_RANKER is on or off, not {v}"))),
    }
}

/// Tokens for `agent:ranker`, minted straight in this copy's database.
struct Own {
    ctx: Ctx,
    now: Mutex<Option<(Redacted, Instant)>>,
}

impl std::fmt::Debug for Own {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Own")
    }
}

impl Own {
    async fn mint(&self) -> stafet_kernel::Result<Redacted> {
        let me = stafet_server::route::ranker();
        let mut m = Mint::new(TokenKind::Access, &me, TOKEN_SECS);
        m.name = Some("inside stafet serve");
        let mut conn = self.ctx.conn().await?;
        Ok(tokens::mint(&mut conn, m).await?.token)
    }
}

impl Credential for Own {
    fn token<'a>(&'a self, _anon: &'a Client) -> BoxFuture<'a, stafet_client::Result<Redacted>> {
        Box::pin(async move {
            let mut now = self.now.lock().await;
            if let Some((t, at)) = now.as_ref()
                && at.elapsed().as_secs() < TOKEN_SECS / 2
            {
                return Ok(t.clone());
            }
            let t = self
                .mint()
                .await
                .map_err(|e| stafet_client::Error::Transport(e.to_string()))?;
            *now = Some((t.clone(), Instant::now()));
            Ok(t)
        })
    }
}

/// Runs it until the copy stops. If it ends, open tasks still move: the
/// board lets any allowed agent claim them after a while.
pub fn start(app: &App, inner: SocketAddr) {
    let own = Own {
        ctx: app.ctx().clone(),
        now: Mutex::default(),
    };
    let stop = CancellationToken::new();
    let (mut down, stopped) = (app.ctx().shutdown_signal(), stop.clone());
    tokio::spawn(async move {
        down.wait().await;
        stopped.cancel();
    });
    tokio::spawn(async move {
        if let Err(e) = run(own, inner, stop).await {
            tracing::error!(error = %e, "the ranker stopped");
        }
    });
}

async fn run(
    own: Own,
    inner: SocketAddr,
    stop: CancellationToken,
) -> std::result::Result<(), String> {
    let client = Client::builder(format!("http://{inner}"))
        .credential(own)
        .build()
        .map_err(|e| e.to_string())?;
    let fw = follower::Follow::new(client.clone(), "helper".parse().expect("a valid channel"));
    let set = ranker::Settings {
        post_min: 0.15,
        concurrent: 8,
        log: None,
    };
    let ranker = ranker::Ranker::new(client, None, set)?;
    follower::run(fw, Arc::new(ranker), stop).await
}
