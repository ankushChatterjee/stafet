//! The client: one connection pool, one credential, and the request loop
//! that every route goes through.

use std::{fmt, sync::Arc, time::Duration};

use bytes::Bytes;
use reqwest::{
    Method, StatusCode, Url,
    header::{self, HeaderName, HeaderValue},
};
use serde::{Serialize, de::DeserializeOwned};
use stafet_proto::{ApiError, ErrorBody, ErrorCode, api::Redacted};

use crate::{
    credential::Credential,
    error::{Error, Result, retryable_status, transport},
    retry::{Retry, retry_after},
    tls,
};

/// How long a request may take beyond its own `wait`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// A typed client for one server. Cheap to clone; clones share connections.
#[derive(Clone)]
pub struct Client {
    t: Arc<Transport>,
    cred: Option<Arc<dyn Credential>>,
}

struct Transport {
    http: reqwest::Client,
    base: Url,
    retry: Retry,
    timeout: Duration,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("url", &self.t.base.as_str())
            .field("credential", &self.cred)
            .finish()
    }
}

/// Sets a [`Client`] up. Plain `http` is allowed only to a loopback address
/// unless [`ClientBuilder::insecure_http`] says otherwise.
pub struct ClientBuilder {
    url: String,
    cred: Option<Arc<dyn Credential>>,
    insecure_http: bool,
    roots: Vec<Vec<u8>>,
    native_roots: bool,
    retry: Retry,
    timeout: Duration,
}

impl ClientBuilder {
    pub fn credential(mut self, c: impl Credential + 'static) -> Self {
        self.cred = Some(Arc::new(c));
        self
    }

    pub fn shared_credential(mut self, c: Arc<dyn Credential>) -> Self {
        self.cred = Some(c);
        self
    }

    /// Allows plain `http` to a host that is not loopback. Tokens then
    /// travel in the clear.
    pub fn insecure_http(mut self, yes: bool) -> Self {
        self.insecure_http = yes;
        self
    }

    /// Trusts this CA certificate (DER) as well.
    pub fn root_certificate(mut self, der: impl Into<Vec<u8>>) -> Self {
        self.roots.push(der.into());
        self
    }

    /// Whether to trust the system's CAs; on by default.
    pub fn native_roots(mut self, yes: bool) -> Self {
        self.native_roots = yes;
        self
    }

    pub fn retry(mut self, r: Retry) -> Self {
        self.retry = r;
        self
    }

    /// How long a request may take, beyond any `wait` it carries.
    pub fn timeout(mut self, d: Duration) -> Self {
        self.timeout = d;
        self
    }

    pub fn build(self) -> Result<Client> {
        let base = parse_base(&self.url, self.insecure_http)?;
        let tls = tls::strict_config(self.native_roots, &self.roots)?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(!self.insecure_http && base.scheme() == "https")
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .user_agent(concat!("stafet-client/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| Error::config(format!("cannot build the HTTP client: {e}")))?;
        Ok(Client {
            t: Arc::new(Transport {
                http,
                base,
                retry: self.retry,
                timeout: self.timeout,
            }),
            cred: self.cred,
        })
    }
}

fn parse_base(url: &str, insecure_http: bool) -> Result<Url> {
    let mut u = Url::parse(url).map_err(|e| Error::config(format!("server URL {url:?}: {e}")))?;
    match u.scheme() {
        "https" => {}
        "http" if insecure_http || tls::is_loopback(&u) => {}
        "http" => {
            return Err(Error::config(format!(
                "{url} is plain http to a host that is not loopback; use https"
            )));
        }
        s => return Err(Error::config(format!("server URL scheme {s:?}: use https"))),
    }
    if u.query().is_some() || u.fragment().is_some() || !u.username().is_empty() {
        return Err(Error::config("a server URL has no query, fragment or user"));
    }
    let path = u.path().trim_end_matches('/').to_owned();
    u.set_path(&path);
    Ok(u)
}

/// One API call, before it is sent.
pub(crate) struct Call {
    method: Method,
    /// Under `/v1`, or at the root when `root` is set.
    path: String,
    root: bool,
    query: Option<String>,
    body: Option<(Bytes, &'static str)>,
    headers: Vec<(HeaderName, HeaderValue)>,
    /// Writes carry an `Idempotency-Key`, which makes them safe to repeat.
    write: bool,
    /// Sent with no `Idempotency-Key` and repeated only when it was never
    /// sent: a repeated refresh would revoke the login.
    once: bool,
    auth: bool,
    wait: Option<u64>,
}

impl Call {
    pub(crate) fn get(path: impl Into<String>) -> Self {
        Self::new(Method::GET, path, false)
    }

    pub(crate) fn delete(path: impl Into<String>) -> Self {
        Self::new(Method::DELETE, path, true)
    }

    pub(crate) fn post(path: impl Into<String>) -> Self {
        Self::new(Method::POST, path, true)
    }

    pub(crate) fn put(path: impl Into<String>) -> Self {
        Self::new(Method::PUT, path, true)
    }

    fn new(method: Method, path: impl Into<String>, write: bool) -> Self {
        Self {
            method,
            path: path.into(),
            root: false,
            query: None,
            body: None,
            headers: vec![],
            write,
            once: false,
            auth: true,
            wait: None,
        }
    }

    pub(crate) fn root(mut self) -> Self {
        self.root = true;
        self
    }

    pub(crate) fn anonymous(mut self) -> Self {
        self.auth = false;
        self
    }

    pub(crate) fn once(mut self) -> Self {
        self.once = true;
        self.write = false;
        self
    }

    pub(crate) fn query(mut self, q: &impl Serialize) -> Result<Self> {
        let s = serde_urlencoded::to_string(q)
            .map_err(|e| Error::config(format!("cannot encode the query: {e}")))?;
        self.query = (!s.is_empty()).then_some(s);
        Ok(self)
    }

    pub(crate) fn json(mut self, body: &impl Serialize) -> Result<Self> {
        let b = serde_json::to_vec(body)
            .map_err(|e| Error::config(format!("cannot encode the body: {e}")))?;
        self.body = Some((b.into(), "application/json"));
        Ok(self)
    }

    pub(crate) fn raw(mut self, body: Bytes, content_type: &'static str) -> Self {
        self.body = Some((body, content_type));
        self
    }

    pub(crate) fn header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.headers.push((name, value));
        self
    }

    /// A long-poll: the timeout grows by `wait`.
    pub(crate) fn wait(mut self, secs: Option<u64>) -> Self {
        self.wait = secs;
        self
    }

    fn repeatable(&self) -> bool {
        !self.once && (self.write || self.method == Method::GET)
    }
}

/// A successful answer's parts.
pub(crate) struct Answer {
    pub body: Bytes,
}

impl Client {
    pub fn builder(url: impl Into<String>) -> ClientBuilder {
        ClientBuilder {
            url: url.into(),
            cred: None,
            insecure_http: false,
            roots: vec![],
            native_roots: true,
            retry: Retry::default(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// The server's base URL, without a trailing slash.
    pub fn url(&self) -> &Url {
        &self.t.base
    }

    /// The same server and connections with another credential, such as
    /// an attempt token.
    pub fn with_credential(&self, c: Arc<dyn Credential>) -> Client {
        Client {
            t: self.t.clone(),
            cred: Some(c),
        }
    }

    /// The same server and connections with no credential.
    pub fn anonymous(&self) -> Client {
        Client {
            t: self.t.clone(),
            cred: None,
        }
    }

    /// The HTTP client underneath, configured for this server's TLS. For a
    /// relay that forwards requests it did not make.
    pub fn http(&self) -> &reqwest::Client {
        &self.t.http
    }

    /// The bearer token the next request would carry.
    pub async fn token(&self) -> Result<Option<Redacted>> {
        match &self.cred {
            None => Ok(None),
            Some(c) => c.token(&self.anonymous()).await.map(Some),
        }
    }

    fn url_for(&self, call: &Call) -> Result<Url> {
        let mut s = self.t.base.as_str().trim_end_matches('/').to_owned();
        if !call.root {
            s.push_str(stafet_proto::api::routes::PREFIX);
        }
        s.push_str(&call.path);
        if let Some(q) = &call.query {
            s.push('?');
            s.push_str(q);
        }
        Url::parse(&s).map_err(|e| Error::config(format!("bad request path: {e}")))
    }

    pub(crate) async fn json<T: DeserializeOwned>(&self, call: Call) -> Result<T> {
        let a = self.send(call).await?;
        decode(200, &a.body)
    }

    /// For routes that answer with no body worth reading.
    pub(crate) async fn empty(&self, call: Call) -> Result<()> {
        self.send(call).await.map(drop)
    }

    pub(crate) async fn send(&self, call: Call) -> Result<Answer> {
        let resp = self.open(call, true).await?;
        let body = resp.bytes().await.map_err(|e| transport(&e))?;
        Ok(Answer { body })
    }

    /// Sends `call`, retrying what is safe to retry, and answers the
    /// successful response with its body unread.
    pub(crate) async fn open(&self, call: Call, timed: bool) -> Result<reqwest::Response> {
        let url = self.url_for(&call)?;
        let key = call
            .write
            .then(|| uuid::Uuid::now_v7().simple().to_string());
        let retry = &self.t.retry;
        let mut tries = 0u32;
        let mut refreshed = false;
        loop {
            tries += 1;
            let token = match (&self.cred, call.auth) {
                (Some(c), true) => Some(c.token(&self.anonymous()).await?),
                _ => None,
            };
            let mut rb = self.t.http.request(call.method.clone(), url.clone());
            if timed {
                let wait = Duration::from_secs(call.wait.unwrap_or(0));
                rb = rb.timeout(self.t.timeout + wait);
            }
            if let Some(t) = &token {
                let mut v = HeaderValue::from_str(&format!("Bearer {}", t.expose()))
                    .map_err(|_| Error::credential("the token is not a valid header value"))?;
                v.set_sensitive(true);
                rb = rb.header(header::AUTHORIZATION, v);
            }
            if let Some(k) = &key {
                rb = rb.header("idempotency-key", k.as_str());
            }
            for (n, v) in &call.headers {
                rb = rb.header(n, v);
            }
            if let Some((b, ct)) = &call.body {
                rb = rb.header(header::CONTENT_TYPE, *ct).body(b.clone());
            }
            let resp = match rb.send().await {
                Ok(r) => r,
                Err(e) => {
                    // A failed connect sent nothing, so any call may repeat.
                    if (e.is_connect() || call.repeatable()) && tries < retry.attempts {
                        tokio::time::sleep(retry.delay(tries)).await;
                        continue;
                    }
                    return Err(transport(&e));
                }
            };
            let status = resp.status();
            if status.is_success() {
                return Ok(resp);
            }
            let after = retry_after(resp.headers());
            let body = resp.bytes().await.unwrap_or_default();
            let err = api_error(status, &body, after);
            if status == StatusCode::UNAUTHORIZED
                && !refreshed
                && let (Some(c), Some(t)) = (&self.cred, &token)
                && c.refused(t)
            {
                refreshed = true;
                continue;
            }
            if retryable_status(status.as_u16()) && call.repeatable() && tries < retry.attempts {
                // Spread out, so those told the same second do not all return in it.
                let wait = after.map_or_else(
                    || retry.delay(tries),
                    |a| a.mul_f64(1.0 + fastrand::f64() / 2.0),
                );
                if wait <= retry.max_retry_after {
                    tracing::debug!(status = status.as_u16(), ?wait, "retrying");
                    tokio::time::sleep(wait).await;
                    continue;
                }
            }
            return Err(err);
        }
    }
}

pub(crate) fn decode<T: DeserializeOwned>(status: u16, body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| Error::Decode {
        status,
        message: e.to_string(),
    })
}

/// The server's error, or one made from the status when the body is not
/// the protocol's (a proxy's page, say).
fn api_error(status: StatusCode, body: &[u8], retry_after: Option<Duration>) -> Error {
    let error = match serde_json::from_slice::<ErrorBody>(body) {
        Ok(b) => b.error,
        Err(_) => {
            let code = match status.as_u16() {
                400 => ErrorCode::Invalid,
                401 => ErrorCode::Unauthenticated,
                403 => ErrorCode::Forbidden,
                404 => ErrorCode::NotFound,
                409 => ErrorCode::Conflict,
                413 => ErrorCode::TooLarge,
                429 => ErrorCode::Busy,
                503 => ErrorCode::Unavailable,
                _ => ErrorCode::Unknown,
            };
            let text = String::from_utf8_lossy(&body[..body.len().min(200)]);
            let reason = status.canonical_reason().unwrap_or("error");
            ApiError::new(code, format!("{reason}: {}", text.trim()))
        }
    };
    Error::Api {
        status: status.as_u16(),
        error,
        retry_after,
    }
}

/// Fills a route's `{param}` and `{*param}` holes. A `*` hole keeps its
/// slashes; every other character outside a safe set is percent-encoded.
pub(crate) fn route(template: &str, params: &[&str]) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    let mut params = params.iter();
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}').map_or(rest.len(), |c| open + c);
        let wild = rest[open + 1..].starts_with('*');
        let value = params.next().copied().unwrap_or_default();
        encode_into(&mut out, value, wild);
        rest = &rest[(close + 1).min(rest.len())..];
    }
    out.push_str(rest);
    out
}

fn encode_into(out: &mut String, s: &str, keep_slash: bool) {
    for b in s.bytes() {
        let safe = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~' | b':' | b'@')
            || (keep_slash && b == b'/');
        if safe {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stafet_proto::api::routes;

    #[test]
    fn routes_fill_and_encode() {
        assert_eq!(
            route(routes::CHANNEL_MESSAGES, &["web/reviews"]),
            "/channels/web/reviews/messages"
        );
        assert_eq!(
            route(routes::AGENT, &["agent:web/fixer"]),
            "/agents/agent:web/fixer"
        );
        assert_eq!(route(routes::HOOK, &["a/b c"]), "/hooks/a%2Fb%20c");
        assert_eq!(
            route(routes::TASK_ACTION, &["msg_1", "renew"]),
            "/tasks/msg_1/renew"
        );
    }

    #[test]
    fn plain_http_only_to_loopback() {
        assert!(parse_base("http://127.0.0.1:7171", false).is_ok());
        assert!(parse_base("http://localhost:7171/", false).is_ok());
        assert!(parse_base("http://[::1]:7171", false).is_ok());
        assert!(parse_base("http://board.example.com", false).is_err());
        assert!(parse_base("http://127.0.0.1.example.com", false).is_err());
        assert!(parse_base("http://board.example.com", true).is_ok());
        assert!(parse_base("https://board.example.com/stafet/", false).is_ok());
        assert!(parse_base("ftp://board.example.com", true).is_err());
        assert!(parse_base("https://u:p@board.example.com", false).is_err());
    }
}
