//! Reads what a request's body still holds once its answer is ready.
//!
//! A server that answers before reading the body (a 413 over the limit, a
//! 401 before an upload) and then closes leaves the rest unread in the
//! socket. Closing a socket with unread data resets the connection, and a
//! client still writing loses the answer with it. So the rest is read and
//! dropped first, up to a bound; past it the connection closes as before.

use std::{
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    body::{Body, BodyDataStream, Bytes},
    extract::Request,
    http::header,
    middleware::Next,
    response::Response,
};
use futures::{Stream, StreamExt};
use tokio::sync::oneshot;

/// The most read and dropped after an answer: a file's limit and some.
const DRAIN_BYTES: usize = 32 << 20;
const DRAIN_TIME: Duration = Duration::from_secs(10);

/// The request's body, which comes back to [`drain_unread`] if whoever
/// holds it drops it before its end.
struct Returning {
    inner: Option<BodyDataStream>,
    back: Option<oneshot::Sender<BodyDataStream>>,
    ended: bool,
}

impl Stream for Returning {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(inner) = self.inner.as_mut() else {
            return Poll::Ready(None);
        };
        let next = inner.poll_next_unpin(cx);
        if let Poll::Ready(None) = next {
            self.ended = true;
        }
        next
    }
}

impl Drop for Returning {
    fn drop(&mut self) {
        if !self.ended
            && let (Some(inner), Some(back)) = (self.inner.take(), self.back.take())
        {
            let _ = back.send(inner);
        }
    }
}

fn has_body(req: &Request) -> bool {
    let h = req.headers();
    match h
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
    {
        Some(n) => n > 0,
        None => h.contains_key(header::TRANSFER_ENCODING),
    }
}

pub(crate) async fn drain_unread(req: Request, next: Next) -> Response {
    if !has_body(&req) {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let (back, rest) = oneshot::channel();
    let body = Body::from_stream(Returning {
        inner: Some(body.into_data_stream()),
        back: Some(back),
        ended: false,
    });
    let res = next.run(Request::from_parts(parts, body)).await;
    let _ = tokio::time::timeout(DRAIN_TIME, async {
        let Ok(mut rest) = rest.await else { return };
        let mut read = 0;
        while let Some(Ok(chunk)) = rest.next().await {
            read += chunk.len();
            if read > DRAIN_BYTES {
                break;
            }
        }
    })
    .await;
    res
}
