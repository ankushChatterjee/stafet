//! The secret proxy: one per attempt, on loopback. The agent sends plain
//! HTTP to `http://127.0.0.1:<port>/<password>/<host>/<path>`; the proxy
//! checks it against the grant, adds the credential, sends it over HTTPS,
//! and scrubs the value from what comes back. The agent never holds the
//! value. See `docs/07_secrets.md` and `docs/13_runner.md`.

mod check;
mod scrub;

use std::{
    convert::Infallible,
    fmt,
    net::SocketAddr,
    sync::{Arc, Mutex},
};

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
    Timestamp,
    api::{Redacted, access::Conditions, secrets::SecretUse},
};
use tokio::net::TcpListener;

pub use check::{Route, Target, check};
pub use scrub::{MASK, Scrubber, forms, replace};

/// A kept secret the proxy adds to requests.
pub struct Kept {
    pub name: String,
    pub value: Redacted,
    pub limits: Conditions,
    /// The header the value goes in, and what comes before it there.
    pub header: HeaderName,
    pub prefix: String,
}

impl Kept {
    /// `Authorization: Bearer <value>`.
    pub fn bearer(name: &str, value: Redacted, limits: Conditions) -> Self {
        Self {
            name: name.into(),
            value,
            limits,
            header: header::AUTHORIZATION,
            prefix: "Bearer ".into(),
        }
    }
}

struct Secret {
    kept: Kept,
    password: String,
    uses: Mutex<Taken>,
}

/// Uses kept between two reports, per secret. Beyond this many they are
/// only counted, so an agent cannot grow the runner's memory without end.
pub const KEEP_USES: usize = 1000;

/// The requests made with one secret since the last report.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Taken {
    pub uses: Vec<SecretUse>,
    /// Requests made past [`KEEP_USES`]: counted, not listed.
    pub skipped: u64,
}

impl Taken {
    fn add(&mut self, u: SecretUse) {
        if self.uses.len() < KEEP_USES {
            self.uses.push(u);
        } else {
            self.skipped += 1;
        }
    }

    pub fn is_empty(&self) -> bool {
        self.uses.is_empty() && self.skipped == 0
    }
}

/// The proxy's record of uses, shared with whoever reports them while the
/// attempt runs.
#[derive(Clone)]
pub struct UseLog(Arc<Vec<Secret>>);

impl UseLog {
    /// The requests made with each secret since the last take, by name.
    pub fn take(&self) -> Vec<(String, Taken)> {
        self.0
            .iter()
            .map(|s| {
                let t = std::mem::take(&mut *s.uses.lock().unwrap_or_else(|e| e.into_inner()));
                (s.kept.name.clone(), t)
            })
            .collect()
    }

    /// Puts back uses that could not be reported, ahead of newer ones,
    /// within the same bound.
    pub fn put_back(&self, name: &str, t: Taken) {
        let Some(s) = self.0.iter().find(|s| s.kept.name == name) else {
            return;
        };
        let mut cur = s.uses.lock().unwrap_or_else(|e| e.into_inner());
        let newer = std::mem::replace(&mut *cur, t);
        let skipped = newer.skipped;
        for u in newer.uses {
            cur.add(u);
        }
        cur.skipped += skipped;
    }
}

/// A running proxy. Dropping it stops it.
pub struct Proxy {
    pub addr: SocketAddr,
    secrets: Arc<Vec<Secret>>,
    task: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<_> = self.secrets.iter().map(|s| s.kept.name.as_str()).collect();
        f.debug_struct("Proxy")
            .field("addr", &self.addr)
            .field("secrets", &names)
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
    pub async fn start(kept: Vec<Kept>, upstream: reqwest::Client) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let secrets = Arc::new(
            kept.into_iter()
                .map(|kept| Secret {
                    kept,
                    password: password(),
                    uses: Mutex::default(),
                })
                .collect::<Vec<_>>(),
        );
        let own = vec![addr.to_string()];
        let s = secrets.clone();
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
        Ok(Self {
            addr,
            secrets,
            task,
        })
    }

    /// `STAFET_PROXY_<NAME>` and its address, for each secret.
    pub fn env(&self) -> Vec<(String, String)> {
        self.secrets
            .iter()
            .map(|s| {
                (
                    env_name(&s.kept.name),
                    format!("http://{}/{}", self.addr, s.password),
                )
            })
            .collect()
    }

    /// The requests made with each secret so far, by name, and forgets them.
    pub fn take_uses(&self) -> Vec<(String, Taken)> {
        self.use_log().take()
    }

    pub fn use_log(&self) -> UseLog {
        UseLog(self.secrets.clone())
    }
}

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
    secrets: Arc<Vec<Secret>>,
    own: Vec<String>,
    upstream: reqwest::Client,
    req: Request<Incoming>,
) -> Result<Response<Body>, Infallible> {
    let routes: Vec<_> = secrets
        .iter()
        .map(|s| Route {
            password: &s.password,
            limits: &s.kept.limits,
        })
        .collect();
    let target = match check(req.method(), req.uri(), req.headers(), &own, &routes) {
        Ok(t) => t,
        Err(why) => {
            tracing::info!(method = %req.method(), why, "proxy refused a request");
            let status = if why == "no such proxy" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::FORBIDDEN
            };
            return Ok(refuse(status, why));
        }
    };
    let secret = &secrets[target.secret];
    let resp = forward(secret, &target, upstream, req).await;
    let status = resp.status().as_u16();
    secret
        .uses
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .add(SecretUse {
            method: resp_method(&resp),
            host: target.host.clone(),
            path: target.path.clone(),
            status,
            at: Timestamp::new(time::OffsetDateTime::now_utc()),
        });
    Ok(strip_method(resp))
}

/// The method rides along on the response until the use is recorded.
#[derive(Clone)]
struct MethodNote(String);

fn resp_method(r: &Response<Body>) -> String {
    r.extensions()
        .get::<MethodNote>()
        .map(|m| m.0.clone())
        .unwrap_or_default()
}

fn strip_method(mut r: Response<Body>) -> Response<Body> {
    r.extensions_mut().remove::<MethodNote>();
    r
}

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
    let mut cred = match HeaderValue::from_str(&format!(
        "{}{}",
        secret.kept.prefix,
        secret.kept.value.expose()
    )) {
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
    let mut r = match sent {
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
    };
    r.extensions_mut().insert(MethodNote(method.to_string()));
    r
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

#[cfg(test)]
mod tests {
    use super::*;

    fn a_use(path: &str) -> SecretUse {
        SecretUse {
            method: "GET".into(),
            host: "api.example.com".into(),
            path: path.into(),
            status: 200,
            at: Timestamp::new(time::OffsetDateTime::UNIX_EPOCH),
        }
    }

    /// An agent cannot grow the runner's memory by making requests: past
    /// the limit they are counted, and a report put back keeps its place.
    #[test]
    fn uses_past_the_limit_are_counted_not_kept() {
        let mut t = Taken::default();
        for i in 0..KEEP_USES + 5 {
            t.add(a_use(&format!("/{i}")));
        }
        assert_eq!((t.uses.len(), t.skipped), (KEEP_USES, 5));

        let s = Secret {
            kept: Kept::bearer("GH", Redacted::new("v"), Conditions::default()),
            password: "p".into(),
            uses: Mutex::default(),
        };
        let log = UseLog(Arc::new(vec![s]));
        log.0[0].uses.lock().unwrap().add(a_use("/newer"));
        let old = Taken {
            uses: vec![a_use("/older")],
            skipped: 2,
        };
        log.put_back("GH", old);
        let (name, t) = log.take().remove(0);
        assert_eq!(name, "GH");
        let paths: Vec<_> = t.uses.iter().map(|u| u.path.as_str()).collect();
        assert_eq!((paths, t.skipped), (vec!["/older", "/newer"], 2));
        assert!(log.take()[0].1.is_empty(), "taken once");
    }
}
