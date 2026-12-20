//! Board calls the helper needs beyond the typed client's:
//!
//! - a post with an `Idempotency-Key` of our choosing, so two copies that
//!   write the same entry write it once. The client picks its own keys, so
//!   this is made on its connection and credential; it belongs in
//!   `stafet-client`;
//! - `POST /can` about another principal, so the feed never links a post
//!   to an agent that may not read it. False when the board cannot say:
//!   the feed links nothing rather than something it should not.

use reqwest::{Method, header};
use serde::{Serialize, de::DeserializeOwned};
use stafet_client::{Client, Error, Result};
use stafet_proto::{
    ApiError, ChannelPath, ErrorBody, ErrorCode, Message, Principal, Resource, Verb,
    api::{access::CanRequest, log::PostMessage},
};

async fn send<B: Serialize, T: DeserializeOwned>(
    c: &Client,
    method: Method,
    path: &str,
    key: Option<&str>,
    body: &B,
) -> Result<T> {
    let url = format!("{}/v1{path}", c.url().as_str().trim_end_matches('/'));
    let mut tries = 0u32;
    loop {
        tries += 1;
        let mut rb = c.http().request(method.clone(), &url).json(body);
        if let Some(t) = c.token().await? {
            let mut v = header::HeaderValue::from_str(&format!("Bearer {}", t.expose()))
                .map_err(|_| Error::Credential("the token is not a header value".into()))?;
            v.set_sensitive(true);
            rb = rb.header(header::AUTHORIZATION, v);
        }
        if let Some(k) = key {
            rb = rb.header("idempotency-key", k);
        }
        let r = match rb.send().await {
            Ok(r) => r,
            Err(e) if tries < 3 && (e.is_connect() || key.is_some()) => {
                tokio::time::sleep(std::time::Duration::from_millis(200 * u64::from(tries))).await;
                continue;
            }
            Err(e) => return Err(Error::Transport(e.to_string())),
        };
        let status = r.status().as_u16();
        let bytes = r
            .bytes()
            .await
            .map_err(|e| Error::Transport(e.to_string()))?;
        if (200..300).contains(&status) {
            return serde_json::from_slice(&bytes).map_err(|e| Error::Decode {
                status,
                message: e.to_string(),
            });
        }
        let error = serde_json::from_slice::<ErrorBody>(&bytes)
            .map(|b| b.error)
            .unwrap_or_else(|_| ApiError::new(ErrorCode::Unknown, format!("status {status}")));
        let e = Error::Api {
            status,
            error,
            retry_after: None,
        };
        if tries < 3 && key.is_some() && e.is_transient() {
            tokio::time::sleep(std::time::Duration::from_millis(200 * u64::from(tries))).await;
            continue;
        }
        return Err(e);
    }
}

/// Posts `m` once for `key`, however many times it is called. A repeat
/// with a different body (another copy's wording) also counts as written.
pub async fn post_once(
    c: &Client,
    channel: &ChannelPath,
    m: &PostMessage,
    key: &str,
) -> Result<Option<Message>> {
    let path = format!("/channels/{}/messages", channel.as_str());
    match send(c, Method::POST, &path, Some(key), m).await {
        Ok(msg) => Ok(Some(msg)),
        Err(e) if e.code() == Some(ErrorCode::IdempotencyMismatch) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether `who` may do `verb` to `what`. False when the board cannot
/// say, as an older board answers.
pub async fn may(c: &Client, who: &Principal, verb: Verb, what: &Resource) -> Result<bool> {
    let q = CanRequest {
        verb,
        resource: what.clone(),
        principal: Some(who.clone()),
    };
    match c.access().can(&q).await {
        Ok(r) => Ok(r.allowed),
        Err(e) if matches!(e.code(), Some(ErrorCode::Invalid | ErrorCode::Forbidden)) => {
            tracing::warn!("the board cannot say what {who} may do; linking nothing to it");
            Ok(false)
        }
        Err(e) => Err(e),
    }
}
