//! `Idempotency-Key`: a write stores its answer in its own transaction, so
//! the answer exists exactly when the write does. A repeat gets the stored
//! answer; the same key with a different request is refused.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::Value;
use sqlx::Row;
use stafet_proto::{ErrorCode, MAX_IDEMPOTENCY_KEY};

use crate::{Caller, Error, Result, Tx};

/// The header's key and the request it came with (method, path and body),
/// which is hashed to tell a retry from a different request.
#[derive(Debug, Clone)]
pub struct Idempotency {
    pub key: String,
    pub request: Vec<u8>,
}

impl Idempotency {
    pub fn new(key: &str, method: &str, path: &str, body: &[u8]) -> Result<Self> {
        if key.is_empty() || key.len() > MAX_IDEMPOTENCY_KEY {
            return Err(Error::invalid(format!(
                "Idempotency-Key is 1 to {MAX_IDEMPOTENCY_KEY} characters"
            )));
        }
        let mut request = Vec::with_capacity(method.len() + path.len() + body.len() + 2);
        for part in [method.as_bytes(), b"\n", path.as_bytes(), b"\n", body] {
            request.extend_from_slice(part);
        }
        Ok(Self {
            key: key.to_owned(),
            request,
        })
    }
}

impl Tx {
    /// Claims `key` for this write, or answers what the first write with it
    /// answered. Call it right after `begin`, before any other write. A
    /// concurrent write with the same key waits here for the first to end.
    pub async fn replay(
        &mut self,
        caller: &Caller,
        key: Option<&Idempotency>,
    ) -> Result<Option<Response>> {
        let Some(key) = key else {
            return Ok(None);
        };
        let principal = caller.principal.to_string();
        let claimed = sqlx::query(
            "insert into idempotency_keys (principal, key, request_hash)
             values ($1, $2, sha256($3))
             on conflict do nothing",
        )
        .bind(&principal)
        .bind(&key.key)
        .bind(&key.request)
        .execute(&mut **self)
        .await?
        .rows_affected()
            == 1;
        if claimed {
            self.idempotency = Some((principal, key.key.clone()));
            return Ok(None);
        }
        let row = sqlx::query(
            "select request_hash = sha256($3) as same, status, body
             from idempotency_keys where principal = $1 and key = $2",
        )
        .bind(&principal)
        .bind(&key.key)
        .bind(&key.request)
        .fetch_one(&mut **self)
        .await?;
        if !row.get::<bool, _>("same") {
            return Err(Error::conflict(
                ErrorCode::IdempotencyMismatch,
                "this Idempotency-Key was used for a different request",
            )
            .with_hint("use a new key for a new request"));
        }
        let status = row.get::<Option<i32>, _>("status").unwrap_or(200);
        let body: Option<Value> = row.get("body");
        let status = u16::try_from(status)
            .ok()
            .and_then(|s| StatusCode::from_u16(s).ok())
            .unwrap_or(StatusCode::OK);
        Ok(Some(
            (status, Json(body.unwrap_or(Value::Null))).into_response(),
        ))
    }

    /// Stores the answer for the key `replay` claimed, if any, then commits.
    pub async fn commit_with<T: Serialize>(
        mut self,
        status: StatusCode,
        body: &T,
    ) -> Result<Response> {
        let body = serde_json::to_value(body)?;
        if let Some((principal, key)) = self.idempotency.take() {
            sqlx::query(
                "update idempotency_keys set status = $3, body = $4
                 where principal = $1 and key = $2",
            )
            .bind(principal)
            .bind(key)
            .bind(i32::from(status.as_u16()))
            .bind(&body)
            .execute(&mut *self)
            .await?;
        }
        self.commit().await?;
        Ok((status, Json(body)).into_response())
    }
}
