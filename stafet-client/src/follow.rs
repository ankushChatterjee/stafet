//! Following the log from a cursor. Both kinds pick up where they left off
//! after the connection drops, so a follower sees every event once.

use bytes::{Buf, BytesMut};
use futures::StreamExt;
use stafet_proto::{
    Cursor, Event,
    api::{log::EventsQuery, routes},
};

use crate::{
    Client,
    client::Call,
    error::{Error, Result},
    retry::Retry,
};

/// How long each long-poll waits when the query does not say.
const DEFAULT_WAIT: u64 = 30;

/// Long-polls `GET /events`, keeping the cursor.
pub struct Follower {
    client: Client,
    query: EventsQuery,
    backoff: Retry,
    failures: u32,
}

impl Follower {
    pub(crate) fn new(client: Client, mut query: EventsQuery) -> Self {
        query.wait.get_or_insert(DEFAULT_WAIT);
        Self {
            client,
            query,
            backoff: Retry::default(),
            failures: 0,
        }
    }

    /// Where the next read starts; `None` until the first answer when it
    /// started at the end.
    pub fn cursor(&self) -> Option<Cursor> {
        self.query.cursor
    }

    /// The next events, waiting as long as it takes. Transient failures
    /// are retried without end; anything else is returned.
    pub async fn next(&mut self) -> Result<Vec<Event>> {
        loop {
            match self.client.events().poll(&self.query).await {
                Ok(page) => {
                    self.failures = 0;
                    self.query.cursor = Some(page.cursor);
                    if !page.events.is_empty() {
                        return Ok(page.events);
                    }
                }
                Err(e) if e.is_transient() => {
                    self.failures = self.failures.saturating_add(1);
                    let d = self.backoff.delay(self.failures);
                    tracing::debug!(error = %e, ?d, "follower retrying");
                    tokio::time::sleep(d).await;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// `GET /events/stream`, as server-sent events. Each event's `id` is its
/// cursor; after a drop the stream reopens with `Last-Event-ID`.
pub struct EventStream {
    client: Client,
    query: EventsQuery,
    body: Option<futures::stream::BoxStream<'static, reqwest::Result<bytes::Bytes>>>,
    buf: BytesMut,
    frame: Frame,
    failures: u32,
}

#[derive(Default)]
struct Frame {
    id: Option<String>,
    data: String,
}

impl EventStream {
    pub(crate) async fn open(client: Client, query: EventsQuery) -> Result<Self> {
        let mut s = Self {
            client,
            query,
            body: None,
            buf: BytesMut::new(),
            frame: Frame::default(),
            failures: 0,
        };
        s.connect().await?;
        Ok(s)
    }

    pub fn cursor(&self) -> Option<Cursor> {
        self.query.cursor
    }

    async fn connect(&mut self) -> Result<()> {
        let mut call = Call::get(routes::EVENTS_STREAM).query(&self.query)?;
        if let Some(c) = self.query.cursor {
            let v = reqwest::header::HeaderValue::from_str(&c.to_string())
                .map_err(|_| Error::config("bad cursor"))?;
            call = call.header(reqwest::header::HeaderName::from_static("last-event-id"), v);
        }
        let resp = self.client.open(call, false).await?;
        self.body = Some(resp.bytes_stream().boxed());
        self.buf.clear();
        self.frame = Frame::default();
        Ok(())
    }

    /// The next event. Reconnects on a drop; returns other errors.
    pub async fn next(&mut self) -> Result<Event> {
        loop {
            if let Some(ev) = self.parse()? {
                self.failures = 0;
                return Ok(ev);
            }
            let chunk = match self.body.as_mut() {
                Some(b) => b.next().await,
                None => None,
            };
            match chunk {
                Some(Ok(c)) => self.buf.extend_from_slice(&c),
                Some(Err(_)) | None => {
                    self.body = None;
                    self.failures = self.failures.saturating_add(1);
                    tokio::time::sleep(Retry::default().delay(self.failures)).await;
                    match self.connect().await {
                        Ok(()) => {}
                        Err(e) if e.is_transient() => {}
                        Err(e) => return Err(e),
                    }
                }
            }
        }
    }

    /// Takes whole lines from the buffer until one ends a frame with data.
    fn parse(&mut self) -> Result<Option<Event>> {
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let line = self.buf.split_to(nl + 1);
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                let f = std::mem::take(&mut self.frame);
                if f.data.is_empty() {
                    continue;
                }
                let ev: Event = serde_json::from_str(&f.data).map_err(|e| Error::Decode {
                    status: 200,
                    message: format!("an event on the stream: {e}"),
                })?;
                self.query.cursor = Some(match f.id.as_deref().map(str::parse) {
                    Some(Ok(c)) => c,
                    _ => ev.cursor,
                });
                return Ok(Some(ev));
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "id" => self.frame.id = Some(value.to_owned()),
                "data" => {
                    if !self.frame.data.is_empty() {
                        self.frame.data.push('\n');
                    }
                    self.frame.data.push_str(value);
                }
                _ => {}
            }
        }
        if self.buf.remaining() > 4 << 20 {
            return Err(Error::Decode {
                status: 200,
                message: "an event on the stream is over 4 MB".into(),
            });
        }
        Ok(None)
    }
}

impl std::fmt::Debug for EventStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventStream")
            .field("cursor", &self.query.cursor)
            .finish()
    }
}
