//! A server per test on a random port, on its own database, and callers
//! with real tokens minted the way the server mints them.

use reqwest::Method;
use serde::Serialize;
use serde_json::Value;
use stafet_kernel::{App, Config, Ctx, Stopper};
use stafet_proto::{Principal, Resource, Verb, api::access::Grant};
use stafet_server::access::{
    grants,
    tokens::{self, Mint, TokenKind},
};
use tokio::task::JoinHandle;

use crate::TestDb;

pub struct TestServer {
    /// `http://127.0.0.1:port`, without `/v1`.
    pub url: String,
    ctx: Ctx,
    stopper: Stopper,
    handle: Option<JoinHandle<()>>,
    http: reqwest::Client,
    bootstrap: std::path::PathBuf,
    // Last, so the server stops before its database is dropped.
    pub db: TestDb,
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    /// Starts with the configuration changed by `tweak`, such as a smaller pool.
    pub async fn start_with(tweak: impl FnOnce(&mut Config)) -> Self {
        Self::start_custom(stafet_server::features(), tweak).await
    }

    /// Starts with these features rather than the server's, to test the
    /// kernel with a feature made for the test. The database still has
    /// every server feature's tables.
    pub async fn start_custom(
        features: Vec<Box<dyn stafet_kernel::Feature>>,
        tweak: impl FnOnce(&mut Config),
    ) -> Self {
        logs();
        stafet_server::listen::raise_file_limit();
        let db = TestDb::new().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let mut config = Config::new(db.url());
        config.listen = addr;
        config.public_url = format!("http://{addr}");
        config.pool_size = 10;
        config.bootstrap_file = std::env::temp_dir().join(format!("{}.invite", db.name()));
        tweak(&mut config);
        let bootstrap = config.bootstrap_file.clone();
        let app = App::start(config, features)
            .await
            .expect("start the server");
        let ctx = app.ctx().clone();
        let stopper = app.stopper();
        let handle = tokio::spawn(async move {
            app.serve(listener).await.expect("serve");
        });
        Self {
            url: format!("http://{addr}"),
            ctx,
            stopper,
            handle: Some(handle),
            http: reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .build()
                .expect("client"),
            bootstrap,
            db,
        }
    }

    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// A caller with a fresh access token and no grants of its own.
    pub async fn caller(&self, principal: &str) -> TestCaller {
        let p: Principal = principal.parse().expect("a principal");
        let mut tx = self.ctx.begin_unlocked().await.expect("begin");
        let minted = tokens::mint(&mut tx, Mint::new(TokenKind::Access, &p, 3600))
            .await
            .expect("mint");
        tx.commit().await.expect("commit");
        self.caller_with_token(p, minted.token.into_inner())
    }

    /// A caller for a token minted some other way, such as an attempt token.
    pub fn caller_with_token(&self, principal: Principal, token: String) -> TestCaller {
        TestCaller {
            principal,
            token,
            base: format!("{}/v1", self.url),
            http: self.http.clone(),
            pool: self.ctx.pool().clone(),
        }
    }

    /// The first admin, made at first start (`user:admin`).
    pub async fn admin(&self) -> TestCaller {
        self.caller("user:admin").await
    }

    /// Writes a grant directly, as an admin would.
    pub async fn grant(&self, principal: &str, verb: Verb, resource: &str) {
        let g = Grant {
            principal: principal.parse().expect("a principal"),
            verb,
            resource: resource.parse::<Resource>().expect("a resource"),
        };
        let mut tx = self.ctx.begin_unlocked().await.expect("begin");
        grants::put(&mut tx, &g, &"user:admin".parse().expect("principal"))
            .await
            .expect("grant");
        tx.commit().await.expect("commit");
    }

    /// Stops the server: long-polls end at once, then in-flight requests.
    pub async fn stop(mut self) {
        self.stopper.stop();
        if let Some(h) = self.handle.take() {
            let _ = h.await;
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stopper.stop();
        let _ = std::fs::remove_file(&self.bootstrap);
    }
}

/// Someone calling the server, with their token.
#[derive(Clone)]
pub struct TestCaller {
    pub principal: Principal,
    pub token: String,
    base: String,
    http: reqwest::Client,
    pool: sqlx::PgPool,
}

/// A response: its status and its JSON body (`Null` when empty).
#[derive(Debug, Clone)]
pub struct Resp {
    pub status: u16,
    pub body: Value,
    pub headers: reqwest::header::HeaderMap,
}

impl Resp {
    /// The error code, for an error response.
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
}

impl TestCaller {
    /// A request to `path` under `/v1`, with this caller's token.
    pub fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token)
    }

    /// The same caller, talking to another copy of the server at `url`
    /// (`http://127.0.0.1:port`, without `/v1`).
    pub fn at(&self, url: &str) -> TestCaller {
        TestCaller {
            base: format!("{url}/v1"),
            ..self.clone()
        }
    }

    /// The same server, with another token, such as an attempt token.
    pub fn with_token(&self, principal: Principal, token: String) -> TestCaller {
        TestCaller {
            principal,
            token,
            ..self.clone()
        }
    }

    pub async fn send(&self, rb: reqwest::RequestBuilder) -> Resp {
        let res = rb.send().await.expect("send");
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        let bytes = res.bytes().await.expect("body");
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()))
        };
        Resp {
            status,
            body,
            headers,
        }
    }

    pub async fn get(&self, path: &str) -> Resp {
        self.send(self.request(Method::GET, path)).await
    }

    /// `GET /events`, once everything committed so far is visible.
    pub async fn events(&self, query: &str) -> Resp {
        settled(&self.pool).await;
        self.get(&format!("/events?{query}")).await
    }

    pub async fn post(&self, path: &str, body: &impl Serialize) -> Resp {
        self.send(self.request(Method::POST, path).json(body)).await
    }

    pub async fn put(&self, path: &str, body: &impl Serialize) -> Resp {
        self.send(self.request(Method::PUT, path).json(body)).await
    }

    pub async fn delete(&self, path: &str, body: &impl Serialize) -> Resp {
        self.send(self.request(Method::DELETE, path).json(body))
            .await
    }
}

/// The server's log in each test's output; `RUST_LOG` picks the level.
fn logs() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
        let _ = tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_test_writer()
            .try_init();
    });
}

/// Waits until readers may see everything committed before the call. A
/// transaction open anywhere on the Postgres server, another test's included,
/// holds them back, so a test that reads at once sees less than it wrote.
pub async fn settled(pool: &sqlx::PgPool) {
    let next: i64 =
        sqlx::query_scalar("select pg_snapshot_xmax(pg_current_snapshot())::text::bigint")
            .fetch_one(pool)
            .await
            .expect("a snapshot");
    while !sqlx::query_scalar::<_, bool>(
        "select pg_snapshot_xmin(pg_current_snapshot())::text::bigint >= $1",
    )
    .bind(next)
    .fetch_one(pool)
    .await
    .expect("a snapshot")
    {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}
