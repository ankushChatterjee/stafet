//! A small JSON client for the harness: the board's HTTP API as a program
//! outside Stafet sees it. It is not `stafet-client`, so a fault in that
//! client does not hide one in the server.

use std::time::Duration;

use reqwest::{Method, header::HeaderMap};
use serde_json::Value;

#[derive(Clone)]
pub struct Api {
    pub base: String,
    token: String,
    http: reqwest::Client,
}

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
    pub headers: HeaderMap,
}

impl Answer {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

impl Api {
    pub fn new(base: &str, token: &str) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            token: token.trim().to_owned(),
            http: reqwest::Client::builder()
                .pool_max_idle_per_host(64)
                .timeout(Duration::from_secs(90))
                .build()
                .expect("an HTTP client"),
        }
    }

    pub fn with_token(&self, token: &str) -> Self {
        Self {
            token: token.trim().to_owned(),
            ..self.clone()
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// One request under `/v1`; a transport error is `Err`.
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        idempotency: Option<&str>,
    ) -> Result<Answer, String> {
        let mut r = self
            .http
            .request(method, format!("{}/v1{path}", self.base))
            .bearer_auth(&self.token);
        if let Some(b) = body {
            r = r.json(b);
        }
        if let Some(k) = idempotency {
            r = r.header("idempotency-key", k);
        }
        let resp = r.send().await.map_err(|e| e.without_url().to_string())?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(Answer {
            status,
            body,
            headers,
        })
    }

    pub async fn get(&self, path: &str) -> Result<Answer, String> {
        self.call(Method::GET, path, None, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Answer, String> {
        self.call(Method::POST, path, Some(body), None).await
    }

    pub async fn delete(&self, path: &str, body: &Value) -> Result<Answer, String> {
        self.call(Method::DELETE, path, Some(body), None).await
    }

    pub async fn put(&self, path: &str, body: &Value) -> Result<Answer, String> {
        self.call(Method::PUT, path, Some(body), None).await
    }

    /// A write that must land: retried with the same key through faults,
    /// until a 2xx or a refusal that is not about load or reachability.
    pub async fn must(
        &self,
        method: Method,
        path: &str,
        body: &Value,
        key: &str,
        give_up: Duration,
    ) -> Result<Answer, String> {
        let until = std::time::Instant::now() + give_up;
        loop {
            let r = self.call(method.clone(), path, Some(body), Some(key)).await;
            match r {
                Ok(a) if a.ok() => return Ok(a),
                Ok(a) if a.status != 429 && a.status < 500 => {
                    return Err(format!("{path}: {} {}", a.status, a.body));
                }
                other => {
                    if std::time::Instant::now() > until {
                        return Err(format!("{path}: gave up: {other:?}"));
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
        }
    }
}
