//! `GET /events` and `GET /events/stream`: the log from a cursor, with only
//! the events on channels the caller may read. A waiting request holds no
//! database connection; the waker tells it when to look again.

use std::{collections::HashMap, convert::Infallible, sync::Mutex, time::Duration};

use axum::{
    Json,
    extract::State,
    http::HeaderMap,
    response::sse::{self, KeepAlive, Sse},
};
use futures::{Stream, stream};
use stafet_kernel::{Caller, Ctx, Error, LogEvent, Query, Result, log::Filter};
use stafet_proto::{
    ChannelPath, Cursor, Event, MAX_WAIT_SECS, Verb,
    api::log::{Events, EventsQuery},
};
use tokio::time::Instant;

const DEFAULT_LIMIT: u32 = 100;
const MAX_LIMIT: u32 = 1000;

/// What one read asks for, from a query.
struct Ask {
    filter: Filter,
    limit: i64,
    wait: Duration,
}

fn ask(q: &EventsQuery) -> Result<Ask> {
    let wait = q.wait.unwrap_or(0);
    if wait > MAX_WAIT_SECS {
        return Err(Error::invalid(format!(
            "wait is 0 to {MAX_WAIT_SECS} seconds"
        )));
    }
    Ok(Ask {
        filter: Filter {
            under: q.under.clone(),
            kinds: q.kinds()?,
        },
        limit: i64::from(q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)),
        wait: Duration::from_secs(wait),
    })
}

/// Reads one page and keeps what the caller may read. The cursor moves past
/// what was dropped too, so a reader never rescans it.
async fn read(ctx: &Ctx, caller: &Caller, after: Cursor, a: &Ask) -> Result<(Vec<Event>, Cursor)> {
    let mut conn = ctx.conn().await?;
    let page = stafet_kernel::log::read(&mut conn, after, &a.filter, a.limit).await?;
    drop(conn);
    let mut readable: HashMap<ChannelPath, bool> = HashMap::new();
    let events = page
        .events
        .into_iter()
        .filter(|e| {
            *readable
                .entry(e.channel.clone())
                .or_insert_with(|| caller.can_on_channel(Verb::Read, &e.channel))
        })
        .map(to_wire)
        .collect();
    Ok((events, page.next))
}

pub(crate) fn to_wire(e: LogEvent) -> Event {
    Event {
        id: e.id,
        cursor: e.cursor,
        channel: e.channel,
        seq: u64::try_from(e.seq).unwrap_or(0),
        kind: e.kind,
        subject: e.subject,
        actor: e.actor,
        via: e.via,
        at: e.at,
        data: e.data,
    }
}

async fn start(ctx: &Ctx, cursor: Option<Cursor>) -> Result<Cursor> {
    match cursor {
        Some(c) => Ok(c),
        None => stafet_kernel::log::end(&mut *ctx.conn().await?).await,
    }
}

/// Waits up to `a.wait` for at least one event after `from`.
async fn next(ctx: &Ctx, caller: &Caller, from: Cursor, a: &Ask) -> Result<(Vec<Event>, Cursor)> {
    let at = Mutex::new(from);
    let deadline = Instant::now() + a.wait;
    let under = a.filter.under.as_ref();
    let found = ctx
        .wait_until(
            deadline,
            |w| w.under(under),
            || async {
                let after = *at.lock().expect("not poisoned");
                let (events, next) = read(ctx, caller, after, a).await?;
                *at.lock().expect("not poisoned") = next;
                Ok((!events.is_empty() || a.wait.is_zero()).then_some((events, next)))
            },
        )
        .await?;
    Ok(found.unwrap_or_else(|| (vec![], *at.lock().expect("not poisoned"))))
}

pub(super) async fn poll(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<EventsQuery>,
) -> Result<Json<Events>> {
    let a = ask(&q)?;
    let from = start(&ctx, q.cursor).await?;
    let (events, cursor) = next(&ctx, &caller, from, &a).await?;
    Ok(Json(Events { events, cursor }))
}

/// How long a stream waits before it checks again, inside its own loop.
const STREAM_WAIT: Duration = Duration::from_secs(25);

/// Server-sent events, each with its cursor as its ID, so `Last-Event-ID`
/// resumes. Ends when the copy shuts down; the client reconnects.
pub(super) async fn stream(
    State(ctx): State<Ctx>,
    caller: Caller,
    headers: HeaderMap,
    Query(q): Query<EventsQuery>,
) -> Result<Sse<impl Stream<Item = std::result::Result<sse::Event, Infallible>>>> {
    let mut a = ask(&q)?;
    a.wait = STREAM_WAIT;
    let resume = headers
        .get("last-event-id")
        .map(|v| {
            v.to_str()
                .map_err(|_| Error::invalid("Last-Event-ID is not text"))?
                .parse::<Cursor>()
                .map_err(Error::from)
        })
        .transpose()?;
    let from = start(&ctx, resume.or(q.cursor)).await?;
    let state = (ctx, caller, a, from, Vec::<Event>::new().into_iter());
    let s = stream::unfold(state, |(ctx, caller, a, mut from, mut buf)| async move {
        loop {
            if let Some(e) = buf.next() {
                let out = sse::Event::default()
                    .id(e.cursor.to_string())
                    .json_data(&e)
                    .unwrap_or_else(|_| sse::Event::default().comment("unencodable event"));
                return Some((Ok(out), (ctx, caller, a, from, buf)));
            }
            if ctx.is_shutting_down() {
                return None;
            }
            match next(&ctx, &caller, from, &a).await {
                Ok((events, cursor)) => {
                    from = cursor;
                    buf = events.into_iter();
                }
                Err(e) => {
                    tracing::warn!(error = %e, "event stream read failed");
                    return None;
                }
            }
        }
    });
    Ok(Sse::new(s).keep_alive(KeepAlive::default()))
}
