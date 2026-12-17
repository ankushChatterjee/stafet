//! Plain HTTP, for what the typed client will not send: malformed bodies,
//! odd paths, missing or repeated headers, and the exact status of a route.

use reqwest::{Method, header::HeaderMap};
use serde_json::Value;
use stafet_client::Client;

/// What a raw request carries.
#[derive(Debug, Clone)]
pub enum Body {
    None,
    Json(Value),
    /// Bytes as given, with their content type.
    Bytes(Vec<u8>, &'static str),
}

/// A response: its status and its body as JSON (`Null` when empty, a
/// string when it is not JSON).
#[derive(Debug, Clone)]
pub struct Resp {
    pub status: u16,
    pub body: Value,
    pub headers: HeaderMap,
}

impl Resp {
    /// The protocol's error code, if the body is an error.
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
}

/// A raw caller on the same connections as a typed client.
#[derive(Clone)]
pub struct Raw {
    http: reqwest::Client,
    base: String,
}

impl Raw {
    pub fn new(client: &Client) -> Self {
        Self {
            http: client.http().clone(),
            base: client.url().as_str().trim_end_matches('/').to_owned(),
        }
    }

    /// `path` is under `/v1` unless it starts with `/.well-known` or is a
    /// root route; pass `root` for those.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        headers: &[(&str, &str)],
        body: Body,
    ) -> Result<Resp, String> {
        let url = if path.starts_with("/v1") || is_root(path) {
            format!("{}{path}", self.base)
        } else {
            format!("{}/v1{path}", self.base)
        };
        let mut rb = self.http.request(method, url);
        if let Some(t) = token {
            rb = rb.bearer_auth(t);
        }
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        rb = match body {
            Body::None => rb,
            Body::Json(v) => rb.json(&v),
            Body::Bytes(b, ct) => rb.header("content-type", ct).body(b),
        };
        let res = rb.send().await.map_err(|e| format!("no answer: {e}"))?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        // A stream that opened has no end to read to.
        let streaming = headers
            .get("content-type")
            .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
        if streaming {
            return Ok(Resp {
                status,
                body: Value::Null,
                headers,
            });
        }
        let bytes = res.bytes().await.map_err(|e| format!("body: {e}"))?;
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Ok(Resp {
            status,
            body,
            headers,
        })
    }
}

fn is_root(path: &str) -> bool {
    path.starts_with("/.well-known") || path == "/healthz" || path == "/readyz"
}
