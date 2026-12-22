//! Assembly: connect, migrate, start the waker and the sweeps, and serve
//! every feature's routes behind one set of layers.

use std::{net::SocketAddr, time::Duration};

use axum::serve::{Listener, ListenerExt};
use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderName, Request, header},
    routing::get,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::{sync::watch, task::JoinHandle};
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, RequestId, SetRequestIdLayer},
    sensitive_headers::SetSensitiveRequestHeadersLayer,
    trace::TraceLayer,
};

use crate::{Config, Ctx, Error, Feature, Result, keyring, migrate, schema::Kernel, sweep};

const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// A started copy: migrated, waking and sweeping, ready to serve.
pub struct App {
    ctx: Ctx,
    router: Router,
    stop: watch::Sender<bool>,
    background: Vec<JoinHandle<()>>,
}

/// Ends a copy: long-polls and streams answer at once, then the server
/// stops taking requests and finishes the ones in flight.
#[derive(Clone)]
pub struct Stopper(watch::Sender<bool>);

impl Stopper {
    pub fn stop(&self) {
        let _ = self.0.send(true);
    }
}

impl App {
    pub async fn start(config: Config, features: Vec<Box<dyn Feature>>) -> Result<App> {
        let keyring = keyring::load(&config)?;
        let options: PgConnectOptions = config
            .database_url
            .parse()
            .map_err(|e| Error::invalid(format!("STAFET_DATABASE_URL: {e}")))?;
        let pool = PgPoolOptions::new()
            .max_connections(config.pool_size)
            .min_connections(1)
            .acquire_timeout(config.pool_wait)
            .connect_with(options.application_name("stafet"))
            .await?;

        let kernel = Kernel;
        let mut all: Vec<&dyn Feature> = vec![&kernel];
        all.extend(features.iter().map(|f| f.as_ref()));
        migrate::migrate(&mut *pool.acquire().await?, &all[1..]).await?;

        let checks: Vec<_> = all.iter().filter_map(|f| f.attempt_check()).collect();
        if checks.len() > 1 {
            return Err(Error::internal(
                "more than one feature checks attempt tokens",
            ));
        }
        let accounts: Vec<_> = all.iter().filter_map(|f| f.accounts()).collect();
        if accounts.len() > 1 {
            return Err(Error::internal(
                "more than one feature finds the account an agent acts for",
            ));
        }
        let sweeps: Vec<_> = all.iter().flat_map(|f| f.sweeps()).collect();
        let kicks = sweep::Kicks::new(sweeps.len());
        let (stop, shutdown) = watch::channel(false);
        let ctx = Ctx::new(
            pool,
            config,
            kicks.clone(),
            shutdown,
            checks.into_iter().next(),
            accounts.into_iter().next(),
            keyring,
        );

        let mut background = vec![tokio::spawn(ctx.waker().clone().run(ctx.clone()))];
        for (i, s) in sweeps.into_iter().enumerate() {
            background.push(tokio::spawn(sweep::run(ctx.clone(), s, kicks.get(i))));
        }
        for f in &all {
            f.on_start(&ctx).await?;
        }

        let mut v1 = Router::new();
        let mut root = Router::new();
        for f in &all {
            v1 = v1.merge(f.routes());
            root = root.merge(f.root_routes());
        }
        let router = root
            .route("/healthz", get(|| async { "ok" }))
            .route("/readyz", get(ready))
            .nest("/v1", v1)
            .fallback(|| async { Error::not_found("no such route") })
            .layer(DefaultBodyLimit::max(ctx.config().body_limit))
            .layer(axum::middleware::from_fn(crate::drain::drain_unread))
            // Outermost last: the Authorization header is marked sensitive
            // before anything can log it, and every span has the request ID.
            .layer(PropagateRequestIdLayer::new(REQUEST_ID))
            .layer(TraceLayer::new_for_http().make_span_with(span))
            .layer(SetRequestIdLayer::new(REQUEST_ID, MakeRequestUuid))
            .layer(SetSensitiveRequestHeadersLayer::new([
                header::AUTHORIZATION,
                header::COOKIE,
            ]))
            .with_state(ctx.clone());
        Ok(App {
            ctx,
            router,
            stop,
            background,
        })
    }

    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    pub fn router(&self) -> Router {
        self.router.clone()
    }

    pub fn stopper(&self) -> Stopper {
        Stopper(self.stop.clone())
    }

    /// Serves until `Stopper::stop` or a [`StopSignal`](crate::StopSignal), then drains and returns.
    /// Any listener will do (a TLS one, say); handlers can read the peer's
    /// address as `ConnectInfo<SocketAddr>`.
    pub async fn serve<L: Listener<Addr = SocketAddr>>(self, listener: L) -> Result<()> {
        let mut told =
            crate::StopSignal::listen().map_err(|e| Error::internal(format!("signals: {e}")))?;
        let mut down = self.ctx.shutdown_signal();
        let stop = self.stop.clone();
        let signal = async move {
            tokio::select! {
                _ = down.wait() => {}
                () = told.recv() => { let _ = stop.send(true); }
            }
        };
        // `tap_io` gives any listener axum's peer-address plumbing.
        let make = self
            .router
            .into_make_service_with_connect_info::<SocketAddr>();
        axum::serve(listener.tap_io(|_| {}), make)
            .with_graceful_shutdown(signal)
            .await
            .map_err(|e| Error::internal(format!("serve: {e}")))?;
        let _ = self.stop.send(true);
        for task in self.background {
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        }
        self.ctx.pool().close().await;
        Ok(())
    }
}

async fn ready(State(ctx): State<Ctx>) -> Result<&'static str> {
    sqlx::query("select 1").execute(ctx.pool()).await?;
    Ok("ok")
}

/// The path only, never the query: a query string can carry anything.
fn span(req: &Request<axum::body::Body>) -> tracing::Span {
    let id = req
        .extensions()
        .get::<RequestId>()
        .and_then(|r| r.header_value().to_str().ok())
        .unwrap_or("-");
    // At error level, so the request's ID is on every error that is logged.
    tracing::error_span!(
        "request",
        id,
        method = %req.method(),
        path = %logged_path(req.uri().path()),
        principal = tracing::field::Empty,
    )
}

/// The path as logged: a segment that is a token, such as a hook's URL
/// key, is replaced, since whoever reads the log must not be able to use it.
fn logged_path(path: &str) -> String {
    path.split('/')
        .map(|s| if s.starts_with("stf_") { "stf_…" } else { s })
        .collect::<Vec<_>>()
        .join("/")
}
