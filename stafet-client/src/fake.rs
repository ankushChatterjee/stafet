//! A scripted board for tests: a real HTTP server on loopback that answers
//! each request from the handlers a test registers, and records what it
//! was sent. Not a server: it holds no rules of its own.

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{HeaderMap, Request, Response, StatusCode, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use stafet_proto::{ApiError, ErrorBody, ErrorCode};
use tokio::net::TcpListener;

/// One request as the fake received it. `path` is without `/v1`.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Recorded {
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.body).expect("a JSON body")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The bearer token, if one was sent.
    pub fn bearer(&self) -> Option<&str> {
        self.header("authorization")?.strip_prefix("Bearer ")
    }
}

/// What a handler answers.
#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Bytes,
    pub delay: Duration,
    /// Drop the connection without answering.
    pub hang_up: bool,
}

impl Reply {
    pub fn json(status: u16, body: &impl Serialize) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), "application/json".into())],
            body: serde_json::to_vec(body).expect("serializable").into(),
            delay: Duration::ZERO,
            hang_up: false,
        }
    }

    pub fn ok(body: &impl Serialize) -> Self {
        Self::json(200, body)
    }

    pub fn error(code: ErrorCode, message: &str) -> Self {
        Self::json(
            code.status(),
            &ErrorBody::from(ApiError::new(code, message)),
        )
    }

    pub fn raw(status: u16, content_type: &str, body: impl Into<Bytes>) -> Self {
        Self {
            status,
            headers: vec![("content-type".into(), content_type.into())],
            body: body.into(),
            delay: Duration::ZERO,
            hang_up: false,
        }
    }

    pub fn hang_up() -> Self {
        Self {
            hang_up: true,
            ..Self::raw(500, "text/plain", "")
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn after(mut self, d: Duration) -> Self {
        self.delay = d;
        self
    }
}

type Handler = Arc<dyn Fn(&Recorded) -> Reply + Send + Sync>;

struct Rule {
    method: String,
    /// Exact, or a prefix when it ends in `*`.
    path: String,
    handler: Handler,
}

#[derive(Default)]
struct Shared {
    rules: Mutex<Vec<Rule>>,
    log: Mutex<Vec<Recorded>>,
    down: AtomicBool,
}

/// The fake. Dropping it stops the server.
pub struct FakeBoard {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeBoard {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeBoard {
    /// Listens on a free loopback port. `/.well-known/stafet` answers with
    /// its own URL unless a test replaces it.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    continue;
                };
                let s = s.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req| answer(s.clone(), req));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(sock), svc)
                        .await;
                });
            }
        });
        let b = Self { addr, shared, task };
        let url = b.url();
        b.on("GET", "/.well-known/stafet", move |_| {
            Reply::ok(&serde_json::json!({"url": url, "version": "fake", "protocol": "1"}))
        });
        b
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Answers `method` on `path` (without `/v1`; a trailing `*` matches a
    /// prefix) with `f`. The newest rule that matches wins.
    pub fn on(
        &self,
        method: &str,
        path: &str,
        f: impl Fn(&Recorded) -> Reply + Send + Sync + 'static,
    ) {
        self.shared.rules.lock().unwrap().push(Rule {
            method: method.into(),
            path: path.into(),
            handler: Arc::new(f),
        });
    }

    /// While down, every connection is dropped unanswered.
    pub fn set_down(&self, down: bool) {
        self.shared.down.store(down, Ordering::SeqCst);
    }

    /// Everything received so far, oldest first.
    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.log.lock().unwrap().clone()
    }

    /// Requests to `method` and `path` (same matching as [`FakeBoard::on`]).
    pub fn requests_to(&self, method: &str, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|r| r.method == method && matches(path, &r.path))
            .collect()
    }
}

fn matches(pattern: &str, path: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => path.starts_with(prefix),
        None => pattern == path,
    }
}

async fn answer(
    s: Arc<Shared>,
    req: Request<Incoming>,
) -> Result<Response<Full<Bytes>>, std::io::Error> {
    if s.down.load(Ordering::SeqCst) {
        return Err(std::io::Error::other("down"));
    }
    let (parts, body) = req.into_parts();
    let body = body
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let full = parts.uri.path();
    let path = full.strip_prefix("/v1").unwrap_or(full).to_owned();
    let rec = Recorded {
        method: parts.method.to_string(),
        path,
        query: parts.uri.query().map(str::to_owned),
        headers: parts.headers,
        body,
    };
    s.log.lock().unwrap().push(rec.clone());
    let handler = s
        .rules
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|r| r.method == rec.method && matches(&r.path, &rec.path))
        .map(|r| r.handler.clone());
    let reply = match handler {
        Some(h) => h(&rec),
        None => Reply::error(ErrorCode::NotFound, "no such route on the fake"),
    };
    if !reply.delay.is_zero() {
        tokio::time::sleep(reply.delay).await;
    }
    if reply.hang_up {
        return Err(std::io::Error::other("hung up"));
    }
    let mut resp = Response::new(Full::new(reply.body));
    *resp.status_mut() =
        StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (n, v) in reply.headers {
        if let (Ok(n), Ok(v)) = (
            hyper::header::HeaderName::from_bytes(n.as_bytes()),
            hyper::header::HeaderValue::from_str(&v),
        ) {
            resp.headers_mut().append(n, v);
        }
    }
    Ok(resp)
}
