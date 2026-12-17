//! Extractors that answer in docs/02's error shape rather than axum's
//! plain-text rejections.

use axum::{
    body::Bytes,
    extract::{FromRequest, FromRequestParts, Request, rejection::BytesRejection},
    http::{StatusCode, request::Parts},
};
use serde::de::DeserializeOwned;

use crate::{Ctx, Error, Idempotency, Result};

/// A JSON body. Unknown fields, bad types and oversized bodies are 400 or 413.
pub struct Json<T>(pub T);

/// A query string.
pub struct Query<T>(pub T);

/// Path parameters.
pub struct Path<T>(pub T);

/// A write's body, and its `Idempotency-Key` if it sent one.
pub struct Write<T> {
    pub body: T,
    pub idempotency: Option<Idempotency>,
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let bytes = if bytes.is_empty() {
        b"{}".as_slice()
    } else {
        bytes
    };
    serde_json::from_slice(bytes).map_err(|e| Error::invalid(format!("the body is not valid: {e}")))
}

fn body_error(e: BytesRejection) -> Error {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        Error::too_large("the body is too large for this route")
    } else {
        Error::invalid(format!("could not read the body: {e}"))
    }
}

impl<T: DeserializeOwned> FromRequest<Ctx> for Json<T> {
    type Rejection = Error;

    async fn from_request(req: Request, ctx: &Ctx) -> Result<Self> {
        let bytes = Bytes::from_request(req, ctx).await.map_err(body_error)?;
        parse(&bytes).map(Self)
    }
}

impl<T: DeserializeOwned> FromRequest<Ctx> for Write<T> {
    type Rejection = Error;

    async fn from_request(req: Request, ctx: &Ctx) -> Result<Self> {
        let key = req
            .headers()
            .get("idempotency-key")
            .map(|v| {
                v.to_str()
                    .map(str::to_owned)
                    .map_err(|_| Error::invalid("Idempotency-Key is not text"))
            })
            .transpose()?;
        let method = req.method().to_string();
        let path = req
            .uri()
            .path_and_query()
            .map_or_else(|| req.uri().path().to_owned(), |p| p.as_str().to_owned());
        let bytes = Bytes::from_request(req, ctx).await.map_err(body_error)?;
        let idempotency = key
            .map(|k| Idempotency::new(&k, &method, &path, &bytes))
            .transpose()?;
        Ok(Self {
            body: parse(&bytes)?,
            idempotency,
        })
    }
}

impl<T: DeserializeOwned + Send> FromRequestParts<Ctx> for Query<T> {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _: &Ctx) -> Result<Self> {
        let q = parts.uri.query().unwrap_or("");
        serde_urlencoded::from_str(q)
            .map(Self)
            .map_err(|e| Error::invalid(format!("the query is not valid: {e}")))
    }
}

impl<T: DeserializeOwned + Send> FromRequestParts<Ctx> for Path<T> {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, ctx: &Ctx) -> Result<Self> {
        axum::extract::Path::<T>::from_request_parts(parts, ctx)
            .await
            .map(|p| Self(p.0))
            .map_err(|e| Error::invalid(format!("the path is not valid: {e}")))
    }
}
