//! `POST /files` streams a body of up to 25 MB into the store, hashing as
//! it goes; `GET /files/{id}` streams it back, always as a download, with
//! a content type that a browser will not run.

use axum::{
    Extension, Json,
    body::Body,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use object_store::{ObjectStoreExt, WriteMultipart};
use sqlx::Row;
use stafet_crypto::{Sha256Stream, hex};
use stafet_kernel::{Caller, Ctx, Error, Path, Query, Result};
use stafet_proto::{
    ChannelPath, Id, IdKind, Timestamp, Verb,
    api::edges::{FileInfo, FileUpload, MAX_FILE},
};
use time::OffsetDateTime;

use super::{Store, path, store};

/// Parts sent to the store at once; each is at most 5 MB in memory.
const PART: usize = 5 * 1024 * 1024;
const IN_FLIGHT: usize = 2;
const MAX_NAME: usize = 255;

/// Types served as themselves. Anything else is `application/octet-stream`.
const SAFE_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "application/pdf",
    "application/json",
    "text/plain",
    "text/csv",
];

fn too_large() -> Error {
    Error::too_large(format!("a file is at most {MAX_FILE} bytes"))
}

pub(super) async fn upload(
    State(ctx): State<Ctx>,
    Extension(s): Extension<Store>,
    caller: Caller,
    Query(q): Query<FileUpload>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response> {
    caller.require_on_channel(Verb::Post, &q.channel)?;
    if let Some(n) = &q.name
        && (n.is_empty() || n.len() > MAX_NAME || n.chars().any(char::is_control))
    {
        return Err(Error::invalid(format!(
            "a file's name is 1 to {MAX_NAME} bytes, no control characters"
        )));
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|v| !v.is_empty() && v.len() <= 100);
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|n| n > MAX_FILE) {
        return Err(too_large());
    }
    let store = store(ctx.config(), &s)?;
    let id = Id::new(IdKind::File);
    let at = path(id.uuid());
    let failed = |e: object_store::Error| Error::internal(format!("file store: {e}"));
    let mut w =
        WriteMultipart::new_with_chunk_size(store.put_multipart(&at).await.map_err(failed)?, PART);
    let mut hash = Sha256Stream::new();
    let mut size: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                let _ = w.abort().await;
                return Err(Error::invalid(format!("could not read the body: {e}")));
            }
        };
        size += chunk.len() as u64;
        if size > MAX_FILE {
            let _ = w.abort().await;
            return Err(too_large());
        }
        hash.update(&chunk);
        if let Err(e) = w.wait_for_capacity(IN_FLIGHT).await {
            let _ = w.abort().await;
            return Err(failed(e));
        }
        w.put(chunk);
    }
    w.finish().await.map_err(failed)?;
    let sha256 = hash.finish();
    let row = sqlx::query(
        "insert into files (id, channel, uploader, name, size, content_type, sha256)
         values ($1, $2, $3, $4, $5, $6, $7) returning created_at",
    )
    .bind(id.uuid())
    .bind(q.channel.as_str())
    .bind(caller.principal.to_string())
    .bind(&q.name)
    .bind(i64::try_from(size).unwrap_or(i64::MAX))
    .bind(&content_type)
    .bind(sha256.as_slice())
    .fetch_one(ctx.pool())
    .await;
    let row = match row {
        Ok(r) => r,
        Err(e) => {
            let _ = store.delete(&at).await;
            return Err(e.into());
        }
    };
    let info = FileInfo {
        id,
        name: q.name,
        size,
        content_type,
        sha256: hex(&sha256),
        created_at: Timestamp::new(row.get::<OffsetDateTime, _>("created_at")),
    };
    Ok((StatusCode::CREATED, Json(info)).into_response())
}

pub(super) async fn download(
    State(ctx): State<Ctx>,
    Extension(s): Extension<Store>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Response> {
    let id = Id::parse_as(IdKind::File, &id)?;
    let missing = || Error::not_found(format!("no file {id}"));
    let mut conn = ctx.conn().await?;
    let row = sqlx::query(
        "select uploader, name, size, content_type,
            array(select distinct m.channel from message_files f
                  join messages m on m.id = f.message where f.file = $1) as channels
         from files where id = $1",
    )
    .bind(id.uuid())
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(missing)?;
    drop(conn);
    let uploader: String = row.get("uploader");
    let readable = uploader == caller.principal.to_string()
        || row
            .get::<Vec<String>, _>("channels")
            .iter()
            .filter_map(|c| c.parse::<ChannelPath>().ok())
            .any(|c| caller.can_on_channel(Verb::Read, &c));
    if !readable {
        return Err(missing());
    }
    let got = store(ctx.config(), &s)?
        .get(&path(id.uuid()))
        .await
        .map_err(|e| match e {
            object_store::Error::NotFound { .. } => missing(),
            e => Error::internal(format!("file store: {e}")),
        })?;
    let name: Option<String> = row.get("name");
    let stored_type: Option<String> = row.get("content_type");
    let mut res = Body::from_stream(got.into_stream()).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(safe_type(stored_type.as_deref())),
    );
    if let Ok(v) = HeaderValue::from_str(&disposition(name.as_deref().unwrap_or("file"))) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    h.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from(row.get::<i64, _>("size")),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private"));
    Ok(res)
}

/// The type to serve: one of a few inert ones as uploaded, else bytes.
fn safe_type(t: Option<&str>) -> &'static str {
    match t.and_then(|t| SAFE_TYPES.iter().find(|s| **s == t)) {
        Some(&"text/plain") => "text/plain; charset=utf-8",
        Some(&"text/csv") => "text/csv; charset=utf-8",
        Some(t) => t,
        None => "application/octet-stream",
    }
}

/// `attachment`, with an ASCII name for old clients and the exact one
/// percent-encoded (RFC 6266).
fn disposition(name: &str) -> String {
    let ascii: String = name
        .chars()
        .map(|c| match c {
            ' '..='~' if !matches!(c, '"' | '\\' | '/' | ';' | '%') => c,
            _ => '_',
        })
        .collect();
    let mut encoded = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_inert_types_are_served_as_themselves() {
        assert_eq!(safe_type(Some("text/html")), "application/octet-stream");
        assert_eq!(safe_type(Some("image/svg+xml")), "application/octet-stream");
        assert_eq!(safe_type(None), "application/octet-stream");
        assert_eq!(safe_type(Some("image/png")), "image/png");
    }

    #[test]
    fn names_cannot_break_the_header() {
        let d = disposition("a\";b\r\n.html");
        assert!(d.starts_with("attachment; filename=\"a__b__.html\""), "{d}");
        assert!(HeaderValue::from_str(&d).is_ok());
        assert!(disposition("../../etc/passwd").contains("filename=\".._.._etc_passwd\""));
    }
}
