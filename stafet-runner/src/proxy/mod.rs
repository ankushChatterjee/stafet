//! The credential proxy: one per attempt, on loopback. The agent sends
//! plain HTTP to `http://127.0.0.1:<port>/<password>/<host>/<path>`; the
//! proxy checks it against the credential's limits, adds the credential,
//! sends it over HTTPS, and scrubs the value from what comes back. The
//! agent never holds the value. It serves only while the claim it was
//! started for is live ([`Gate`]), and reports each request, allowed or
//! refused, to a [`Sink`]. See `docs/07_secrets.md` and `docs/13_runner.md`.

mod check;
mod scrub;

use std::{
    convert::Infallible,
    fmt,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Instant,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use futures::StreamExt;
use http_body_util::{BodyExt, StreamBody, combinators::BoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::{Frame, Incoming},
    header::{self, HeaderName, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use stafet_proto::{
    AgentPattern, Id, Principal,
    api::{Redacted, credentials::ReportedUse},
    credentials::Limits,
};
use tokio::net::TcpListener;

pub use check::{Route, Target, attribute, check};
pub use scrub::{MASK, Scrubber, forms, replace};

/// A credential the proxy adds to requests.
pub struct Kept {
    pub name: String,
    pub value: Redacted,
    pub limits: Limits,
    /// The agents it serves; `None`: every agent of the runner.
    pub agents: Option<Vec<AgentPattern>>,
    /// The header the value goes in, and what comes before it there.
    pub header: HeaderName,
    pub prefix: String,
}

impl Kept {
    /// `Authorization: Bearer <value>`.
    pub fn bearer(name: &str, value: Redacted, limits: Limits) -> Self {
        Self {
            name: name.into(),
            value,
            limits,
            agents: None,
            header: header::AUTHORIZATION,
            prefix: "Bearer ".into(),
        }
    }
}

/// Whether the claim the proxy was started for is live, by the runner's
/// reading: open until a time (a lease after the last answered renewal),
/// and shut for good when the claim ends or is lost.
#[derive(Clone)]
pub struct Gate(Arc<Mutex<Option<Instant>>>);

impl Gate {
    pub fn open_until(until: Instant) -> Self {
        Self(Arc::new(Mutex::new(Some(until))))
    }

    /// Moves the end of the lease; a shut gate stays shut.
    pub fn extend(&self, until: Instant) {
        if let Some(u) = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            *u = until;
        }
    }

    pub fn shut(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn is_open(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|u| Instant::now() < u)
    }
}

/// Where the proxy reports each request. It must not wait on the board:
/// the runner's audit queues the report and sends it in a batch.
pub type Sink = Arc<dyn Fn(ReportedUse) + Send + Sync>;

/// Whom a proxy runs for.
pub struct Serves {
    pub agent: Principal,
    pub task: Id,
    pub epoch: u64,
    pub gate: Gate,
    pub sink: Sink,
}

struct Secret {
    kept: Kept,
    password: String,
}

struct Shared {
    secrets: Vec<Secret>,
    serves: Serves,
}

impl Shared {
    fn report(&self, s: &Secret, method: &str, host: String, path: String, why: Option<&str>) {
        (self.serves.sink)(ReportedUse {
            credential: s.kept.name.clone(),
            agent: self.serves.agent.clone(),
            task: self.serves.task,
            epoch: self.serves.epoch,
            host,
            method: method.to_owned(),
            path,
            allowed: why.is_none(),
            reason: why.map(str::to_owned),
        });
    }
}

/// A running proxy. Dropping it stops it.
pub struct Proxy {
    pub addr: SocketAddr,
    shared: Arc<Shared>,
    task: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<_> = self
            .shared
            .secrets
            .iter()
            .map(|s| s.kept.name.as_str())
            .collect();
        f.debug_struct("Proxy")
            .field("addr", &self.addr)
            .field("credentials", &names)
            .finish()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Hop-by-hop headers, and ones the proxy sets itself.
const DROPPED: [&str; 11] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
    "accept-encoding",
];

impl Proxy {
    /// Listens on a free loopback port. `upstream` sends the requests; it
    /// must not follow redirects.
    pub async fn start(
        kept: Vec<Kept>,
        upstream: reqwest::Client,
        serves: Serves,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared {
            secrets: kept
                .into_iter()
                .map(|kept| Secret {
                    kept,
                    password: password(),
                })
                .collect(),
            serves,
        });
        let own = vec![addr.to_string()];
        let s = shared.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    // Out of file descriptors, most likely: give some back
                    // rather than spin.
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                };
                let (s, own, up) = (s.clone(), own.clone(), upstream.clone());
                tokio::spawn(async move {
                    let svc =
                        service_fn(move |req| handle(s.clone(), own.clone(), up.clone(), req));
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(sock), svc)
                        .await;
                });
            }
        });
        Ok(Self { addr, shared, task })
    }

    /// `STAFET_PROXY_<NAME>` and its address, for each secret; then what
    /// makes git use them by itself.
    pub fn env(&self) -> Vec<(String, String)> {
        let at = |s: &Secret| format!("http://{}/{}", self.addr, s.password);
        let secrets = &self.shared.secrets;
        let mut env: Vec<_> = secrets
            .iter()
            .map(|s| (env_name(&s.kept.name), at(s)))
            .collect();
        let git: Vec<_> = secrets
            .iter()
            .flat_map(|s| git_urls(&at(s), &s.kept.limits))
            .collect();
        if !git.is_empty() {
            env.push(("GIT_CONFIG_COUNT".into(), git.len().to_string()));
        }
        for (i, (proxied, url)) in git.into_iter().enumerate() {
            env.push((
                format!("GIT_CONFIG_KEY_{i}"),
                format!("url.{proxied}.insteadOf"),
            ));
            env.push((format!("GIT_CONFIG_VALUE_{i}"), url));
        }
        env
    }
}

/// What git is to read as the proxy's address, so `git clone` of a repo's
/// usual URL goes through it and its remote stays that URL. A credential
/// limited to paths takes only those, so two for one host both work. A
/// wildcard host has no one address to write.
fn git_urls(proxy: &str, l: &Limits) -> Vec<(String, String)> {
    let all = [String::from("/")];
    let paths = if l.paths.is_empty() {
        &all[..]
    } else {
        &l.paths
    };
    let mut out = vec![];
    for h in l.hosts.iter().filter(|h| !h.contains('*')) {
        for p in paths {
            let bare = p.strip_prefix('/').unwrap_or(p);
            for url in [
                format!("https://{h}/{bare}"),
                format!("ssh://git@{h}/{bare}"),
                format!("git@{h}:{bare}"),
            ] {
                out.push((format!("{proxy}/{h}/{bare}"), url));
            }
        }
    }
    out
}

/// Whether a request is git's own protocol over HTTP.
fn is_git(t: &Target) -> bool {
    let query = t.query.as_deref().unwrap_or_default();
    t.path.ends_with("/git-upload-pack")
        || t.path.ends_with("/git-receive-pack")
        || (t.path.ends_with("/info/refs") && query.starts_with("service=git-"))
}

/// The user git hosts expect beside a token as the password. GitHub names
/// it; others take any.
const GIT_USER: &str = "x-access-token";

/// `STAFET_PROXY_` and the name, upper case, other characters as `_`.
pub fn env_name(secret: &str) -> String {
    let mut s = String::from("STAFET_PROXY_");
    s.extend(secret.chars().map(|c| {
        if c.is_ascii_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        }
    }));
    s
}

/// 256 random bits from the cryptography library, path-safe.
fn password() -> String {
    stafet_crypto::token::Token::generate(stafet_crypto::token::TokenKind::Nonce)
        .map(|t| t.expose()[5..].to_owned())
        .expect("the system's random generator works")
}

type Body = BoxBody<Bytes, std::io::Error>;

fn refuse(status: StatusCode, why: &str) -> Response<Body> {
    let body = http_body_util::Full::new(Bytes::from(format!("stafet proxy: {why}\n")))
        .map_err(|e: Infallible| match e {})
        .boxed();
    let mut r = Response::new(body);
    *r.status_mut() = status;
    r
}

async fn handle(
    shared: Arc<Shared>,
    own: Vec<String>,
    upstream: reqwest::Client,
    req: Request<Incoming>,
) -> Result<Response<Body>, Infallible> {
    let routes: Vec<_> = shared
        .secrets
        .iter()
        .map(|s| Route {
            password: &s.password,
            limits: &s.kept.limits,
            agents: s.kept.agents.as_deref(),
        })
        .collect();
    let method = req.method().to_string();
    let checked = if shared.serves.gate.is_open() {
        check(
            req.method(),
            req.uri(),
            req.headers(),
            &own,
            &shared.serves.agent,
            &routes,
        )
    } else {
        Err(CLAIM_ENDED)
    };
    let target = match checked {
        Ok(t) => t,
        Err(why) => {
            tracing::info!(method = %req.method(), why, "proxy refused a request");
            // A request that names a credential is that credential's use,
            // refused; one that names none is nobody's.
            let status = match attribute(req.uri(), &routes) {
                Some((i, host, path)) => {
                    shared.report(&shared.secrets[i], &method, host, path, Some(why));
                    StatusCode::FORBIDDEN
                }
                None => StatusCode::NOT_FOUND,
            };
            return Ok(refuse(status, why));
        }
    };
    let secret = &shared.secrets[target.secret];
    // Before the request goes out, so one that never answers is still told.
    shared.report(
        secret,
        &method,
        target.host.clone(),
        target.path.clone(),
        None,
    );
    Ok(forward(secret, &target, upstream, req).await)
}

/// Why a request is refused once its claim is over.
const CLAIM_ENDED: &str = "the claim has ended";

async fn forward(
    secret: &Secret,
    t: &Target,
    upstream: reqwest::Client,
    req: Request<Incoming>,
) -> Response<Body> {
    let method = req.method().clone();
    let mut url = format!("https://{}{}", t.host, t.path);
    if let Some(q) = &t.query {
        url.push('?');
        url.push_str(q);
    }
    let mut headers = req.headers().clone();
    for h in DROPPED {
        headers.remove(h);
    }
    // The credential is the proxy's to set; one the agent sent is dropped.
    headers.remove(header::AUTHORIZATION);
    headers.remove(&secret.kept.header);
    let value = secret.kept.value.expose();
    let text = if is_git(t) {
        // Git hosts take a token as a password, and not as a bearer.
        format!("Basic {}", STANDARD.encode(format!("{GIT_USER}:{value}")))
    } else {
        format!("{}{value}", secret.kept.prefix)
    };
    let mut cred = match HeaderValue::from_str(&text) {
        Ok(v) => v,
        Err(_) => return refuse(StatusCode::BAD_GATEWAY, "the secret is not a header value"),
    };
    cred.set_sensitive(true);
    headers.insert(secret.kept.header.clone(), cred);
    headers.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );

    let body = reqwest::Body::wrap_stream(
        http_body_util::BodyStream::new(req.into_body())
            .filter_map(|f| async move { f.map(|f| f.into_data().ok()).transpose() }),
    );
    let sent = upstream
        .request(method.clone(), &url)
        .headers(headers)
        .body(body)
        .send()
        .await;
    match sent {
        // Compressed, the value would pass the scrubber in a form it
        // cannot see; it was asked for `identity`.
        Ok(up) if compressed(up.headers()) => {
            tracing::info!(host = %t.host, "proxy refused a compressed answer");
            refuse(StatusCode::BAD_GATEWAY, "the upstream answered compressed")
        }
        Ok(up) => scrubbed(up, secret.kept.value.expose().as_bytes()),
        Err(e) => {
            tracing::info!(host = %t.host, error = %e.without_url(), "proxy upstream failed");
            refuse(StatusCode::BAD_GATEWAY, "the upstream request failed")
        }
    }
}

fn compressed(h: &hyper::HeaderMap) -> bool {
    h.get_all(header::CONTENT_ENCODING).iter().any(|v| {
        v.to_str().map_or(true, |v| {
            v.split(',')
                .any(|c| !c.trim().is_empty() && !c.trim().eq_ignore_ascii_case("identity"))
        })
    })
}

/// The upstream answer with the value, in each of its forms, replaced in
/// every header and across the body's chunks. Redirects come back as they
/// are, also scrubbed.
fn scrubbed(up: reqwest::Response, value: &[u8]) -> Response<Body> {
    let value_forms = forms(value);
    let status = up.status();
    let mut headers = up.headers().clone();
    for h in DROPPED.iter().chain(&["content-length"]) {
        headers.remove(*h);
    }
    let names: Vec<_> = headers.keys().cloned().collect();
    for n in names {
        let vals: Vec<_> = headers
            .get_all(&n)
            .iter()
            .map(|v| replace(v.as_bytes(), &value_forms))
            .collect();
        headers.remove(&n);
        for v in vals {
            if let Ok(v) = HeaderValue::from_bytes(&v) {
                headers.append(n.clone(), v);
            }
        }
    }
    let scrub = Arc::new(Mutex::new(Scrubber::new(value)));
    let tail = scrub.clone();
    let stream = up
        .bytes_stream()
        .map(move |c| {
            let mut s = scrub.lock().unwrap_or_else(|e| e.into_inner());
            c.map(|c| Frame::data(Bytes::from(s.push(&c))))
                .map_err(|_| std::io::Error::other("upstream body broke off"))
        })
        .chain(futures::stream::once(async move {
            let mut s = tail.lock().unwrap_or_else(|e| e.into_inner());
            Ok(Frame::data(Bytes::from(s.finish())))
        }));
    let mut r = Response::new(BodyExt::boxed(StreamBody::new(stream)));
    *r.status_mut() = status;
    *r.headers_mut() = headers;
    r
}
