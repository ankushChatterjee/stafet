//! A real board (`stafet-testkit`: the server on its own Postgres
//! database), clients for its principals, a webhook receiver, and a way to
//! run a part and kill it at random.

#![allow(dead_code)]

use std::{
    convert::Infallible,
    future::Future,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use stafet_client::{Client, Retry, StaticToken};
use stafet_helper::config::DeciderConfig;
use stafet_testkit::TestServer;
use tokio_util::sync::CancellationToken;

pub async fn server() -> TestServer {
    TestServer::start().await
}

/// A server that keeps keys, which subscriptions need.
pub async fn server_with_keys() -> (TestServer, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("master.key");
    stafet_kernel::keyring::generate(&path).unwrap();
    let s = TestServer::start_with(move |c| c.master_key_file = Some(path)).await;
    (s, dir)
}

pub async fn client(s: &TestServer, principal: &str) -> Client {
    let c = s.caller(principal).await;
    Client::builder(&s.url)
        .credential(StaticToken::new(c.token))
        .retry(Retry {
            attempts: 2,
            ..Retry::default()
        })
        .timeout(Duration::from_secs(40))
        .build()
        .unwrap()
}

/// The scripted decider, built as an example of this crate.
pub fn decider_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|d| d.join("examples/scripted_decider"))
        .find(|p| p.is_file())
        .expect("the scripted_decider example is built: run `cargo test -p stafet-helper`")
}

pub fn decider(script: &[&str]) -> DeciderConfig {
    let mut command = vec![decider_bin().display().to_string()];
    command.extend(script.iter().map(|s| (*s).to_owned()));
    DeciderConfig {
        command: Some(command),
        rules: None,
        timeout: 5,
        max_output: 1 << 20,
        concurrency: 2,
        env: vec![],
    }
}

/// Runs copies of a part, killing one at a random moment every so often
/// and starting it again, until `stop` fires. `start` makes one copy.
pub async fn chaos<F, Fut>(copies: usize, stop: CancellationToken, start: F) -> u32
where
    F: Fn(CancellationToken) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut running: Vec<_> = (0..copies)
        .map(|_| {
            let t = stop.child_token();
            (tokio::spawn(start(t.clone())), t)
        })
        .collect();
    let mut kills = 0;
    while !stop.is_cancelled() {
        let wait = Duration::from_millis(fastrand::u64(30..400));
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = stop.cancelled() => break,
        }
        // An abort drops the copy wherever it is: mid-request, between a
        // write and its cursor, or idle.
        let i = fastrand::usize(..running.len());
        running[i].0.abort();
        kills += 1;
        let t = stop.child_token();
        running[i] = (tokio::spawn(start(t.clone())), t);
    }
    for (h, t) in running {
        t.cancel();
        let _ = h.await;
    }
    kills
}

/// Waits until `check` passes, or panics after `secs`.
pub async fn until<F, Fut>(secs: u64, what: &str, check: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = bool>,
{
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < end {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for {what}");
}

/// One request a receiver got.
#[derive(Debug, Clone)]
pub struct Got {
    pub id: String,
    pub timestamp: String,
    pub signature: String,
    pub body: Bytes,
}

/// A webhook receiver on loopback. `mode`: 0 answers 204, 1 answers 500,
/// 2 fails one in four, 3 redirects to `redirect`.
#[derive(Clone)]
pub struct Receiver {
    pub url: String,
    pub got: Arc<Mutex<Vec<Got>>>,
    pub mode: Arc<AtomicU32>,
    pub redirect: Arc<Mutex<String>>,
}

impl Receiver {
    pub async fn start() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/in", listener.local_addr().unwrap());
        let r = Self {
            url,
            got: Arc::default(),
            mode: Arc::default(),
            redirect: Arc::default(),
        };
        let me = r.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let me = me.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req| me.clone().answer(req));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });
        r
    }

    async fn answer(self, req: Request<Incoming>) -> Result<Response<Full<Bytes>>, Infallible> {
        let h = |n: &str| {
            req.headers()
                .get(n)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        let (id, timestamp, signature) = (
            h("webhook-id"),
            h("webhook-timestamp"),
            h("webhook-signature"),
        );
        let body = req
            .into_body()
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        let mode = self.mode.load(Ordering::SeqCst);
        let status = match mode {
            1 => 500,
            2 if fastrand::u8(..4) == 0 => 503,
            3 => 302,
            _ => 204,
        };
        if status == 204 {
            self.got.lock().unwrap().push(Got {
                id,
                timestamp,
                signature,
                body,
            });
        }
        let mut res = Response::builder().status(status);
        if status == 302 {
            res = res.header("location", self.redirect.lock().unwrap().clone());
        }
        Ok(res.body(Full::new(Bytes::from_static(b"ignored"))).unwrap())
    }

    pub fn ids(&self) -> Vec<String> {
        self.got
            .lock()
            .unwrap()
            .iter()
            .map(|g| g.id.clone())
            .collect()
    }

    /// Distinct IDs in the order each first arrived.
    pub fn first_seen(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        self.ids()
            .into_iter()
            .filter(|i| seen.insert(i.clone()))
            .collect()
    }
}
