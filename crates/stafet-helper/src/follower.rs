//! The follower framework: follow the log from a cursor saved on the
//! board, in batches, with retries; record and skip an event that keeps
//! failing; stop cleanly.
//!
//! **Copies share.** The cursor is saved with compare and set. Copies of one
//! follower each read from the saved cursor and handle what they read;
//! whoever saves first wins, and a copy that loses adopts the newer cursor.
//! There is no lease, so two copies may both handle a batch. That is safe
//! because every follower's effect is idempotent: a feed entry is keyed by
//! post and task, and a webhook receiver drops repeats by `webhook-id`.
//! Taking turns would need a lock the board does not have, and a copy that
//! died holding it would stall everyone.

use std::{sync::Arc, time::Duration};

use futures::future::BoxFuture;
use stafet_client::{Client, Retry};
use stafet_proto::{
    ChannelPath, Cursor, ErrorCode, Event, EventKind,
    api::{
        edges::PutCursor,
        log::{EventsQuery, PostMessage},
    },
};
use tokio_util::sync::CancellationToken;

use crate::board;

/// How a batch failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Retry without end: the board or a receiver is away.
    Transient(String),
    /// Counts toward giving up on the event.
    Failed(String),
    /// Stop following without moving the cursor.
    Stop(String),
}

impl Failure {
    /// A client error, sorted by whether waiting can fix it.
    pub fn from_client(what: &str, e: &stafet_client::Error) -> Self {
        let m = format!("{what}: {e}");
        if e.is_transient() {
            Self::Transient(m)
        } else {
            Self::Failed(m)
        }
    }
}

/// Where a cursor not saved yet begins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    Beginning,
    /// What happens from now on.
    End,
    /// After this cursor. A saved cursor behind it is moved up to it, so a
    /// follower made again under an old name skips what came before.
    At(Cursor),
}

/// Something that follows the log.
pub trait Follower: Send + Sync + 'static {
    /// Names the saved cursor, under the follower's own principal.
    fn name(&self) -> String;
    /// Only events in this channel and below.
    fn under(&self) -> Option<ChannelPath> {
        None
    }
    /// Only these kinds; all when empty.
    fn kinds(&self) -> Vec<EventKind> {
        vec![]
    }
    /// Most events in a batch, and how long a batch may gather.
    fn batch(&self) -> (usize, Duration) {
        (20, Duration::ZERO)
    }
    fn start(&self) -> Start {
        Start::End
    }
    fn handle<'a>(&'a self, events: &'a [Event]) -> BoxFuture<'a, Result<(), Failure>>;
}

/// What the framework is given.
#[derive(Clone)]
pub struct Follow {
    pub client: Client,
    /// Where an event given up on is recorded.
    pub notices: ChannelPath,
    /// Tries of a failing event before it is recorded and skipped.
    pub poison_after: u32,
    pub backoff: Retry,
    /// Seconds each long-poll waits.
    pub wait: u64,
}

impl Follow {
    pub fn new(client: Client, notices: ChannelPath) -> Self {
        Self {
            client,
            notices,
            poison_after: 3,
            backoff: Retry {
                max_delay: Duration::from_secs(60),
                ..Retry::default()
            },
            wait: 20,
        }
    }
}

enum Done {
    Ok,
    Stop(String),
    Interrupted,
}

/// Follows until `stop` fires or the follower stops itself. A batch being
/// handled when `stop` fires is finished and its cursor saved.
pub async fn run(fw: Follow, f: Arc<dyn Follower>, stop: CancellationToken) -> Result<(), String> {
    let name = f.name();
    let mut saved = load(&fw, f.as_ref(), &stop).await?;
    let mut pos = saved;
    let kinds = f.kinds();
    let (max, window) = f.batch();
    while !stop.is_cancelled() {
        let mut q = EventsQuery {
            cursor: Some(pos),
            under: f.under(),
            kinds: (!kinds.is_empty()).then(|| {
                kinds
                    .iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(",")
            }),
            limit: Some(u32::try_from(max).unwrap_or(u32::MAX)),
            wait: Some(fw.wait),
        };
        let mut events = match poll(&fw, &q, &stop).await {
            Some(p) => {
                pos = p.cursor;
                p.events
            }
            None => continue,
        };
        let began = tokio::time::Instant::now();
        while !events.is_empty() && events.len() < max && began.elapsed() < window {
            let left = window.saturating_sub(began.elapsed());
            q.cursor = Some(pos);
            q.limit = Some(u32::try_from(max - events.len()).unwrap_or(1));
            q.wait = Some(left.as_secs_f64().ceil() as u64);
            match poll(&fw, &q, &stop).await {
                Some(p) => {
                    pos = p.cursor;
                    events.extend(p.events);
                }
                None => break,
            }
        }
        if !events.is_empty() {
            match handle(&fw, f.as_ref(), &events, &stop).await {
                Done::Ok => {}
                Done::Interrupted => return Ok(()),
                Done::Stop(why) => {
                    tracing::info!(follower = %name, %why, "stopped");
                    return Ok(());
                }
            }
        }
        if pos != saved {
            saved = save(&fw, &name, saved, pos).await;
            pos = pos.max(saved);
        }
    }
    Ok(())
}

async fn poll(
    fw: &Follow,
    q: &EventsQuery,
    stop: &CancellationToken,
) -> Option<stafet_proto::api::log::Events> {
    let mut fails = 0;
    loop {
        let events = fw.client.events();
        let r = tokio::select! {
            r = events.poll(q) => r,
            () = stop.cancelled() => return None,
        };
        match r {
            Ok(p) => return Some(p),
            Err(e) => {
                fails += 1;
                tracing::warn!(error = %e, "reading the log");
                if sleep(fw.backoff.delay(fails), stop).await {
                    return None;
                }
            }
        }
    }
}

/// Sleeps unless stopped first; answers whether it was stopped.
async fn sleep(d: Duration, stop: &CancellationToken) -> bool {
    tokio::select! {
        () = tokio::time::sleep(d) => false,
        () = stop.cancelled() => true,
    }
}

async fn load(fw: &Follow, f: &dyn Follower, stop: &CancellationToken) -> Result<Cursor, String> {
    let name = f.name();
    let mut fails = 0;
    loop {
        let r: stafet_client::Result<()> = match fw.client.cursors().get(&name).await {
            Ok(c) => match f.start() {
                Start::At(at) if at > c.cursor => {
                    let put = PutCursor {
                        cursor: at,
                        expect: Some(c.cursor),
                    };
                    match fw.client.cursors().put(&name, &put).await {
                        Ok(s) => return Ok(s.cursor),
                        Err(e) if e.code() == Some(ErrorCode::Conflict) => continue,
                        Err(e) => Err(e),
                    }
                }
                _ => return Ok(c.cursor),
            },
            Err(e) if e.code() == Some(ErrorCode::NotFound) => {
                let at = match f.start() {
                    Start::Beginning => Ok(Cursor::START),
                    Start::At(at) => Ok(at),
                    Start::End => fw
                        .client
                        .events()
                        .poll(&EventsQuery {
                            wait: Some(0),
                            limit: Some(1),
                            ..EventsQuery::default()
                        })
                        .await
                        .map(|p| p.cursor),
                };
                match at {
                    Ok(c) => {
                        let put = PutCursor {
                            cursor: c,
                            expect: None,
                        };
                        match fw.client.cursors().put(&name, &put).await {
                            Ok(s) => return Ok(s.cursor),
                            // Another copy saved one first: read it.
                            Err(e) if e.code() == Some(ErrorCode::Conflict) => continue,
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            if !e.is_transient() {
                return Err(format!("cursor {name}: {e}"));
            }
            fails += 1;
            if sleep(fw.backoff.delay(fails), stop).await {
                return Err("stopped".into());
            }
        }
    }
}

/// Moves the saved cursor from `from` to `to`. Answers where it is now,
/// which is past `to` if another copy got further.
async fn save(fw: &Follow, name: &str, mut from: Cursor, to: Cursor) -> Cursor {
    for _ in 0..5 {
        let put = PutCursor {
            cursor: to,
            expect: Some(from),
        };
        match fw.client.cursors().put(name, &put).await {
            Ok(s) => return s.cursor,
            Err(e) if e.code() == Some(ErrorCode::Conflict) => {
                match fw.client.cursors().get(name).await {
                    Ok(now) if now.cursor >= to => return now.cursor,
                    Ok(now) => from = now.cursor,
                    Err(e) => {
                        tracing::warn!(error = %e, "reading cursor {name}");
                        return from;
                    }
                }
            }
            Err(e) => {
                // Not saved: a restart repeats these events, which is safe.
                tracing::warn!(error = %e, "saving cursor {name}");
                return from;
            }
        }
    }
    from
}

async fn handle(fw: &Follow, f: &dyn Follower, events: &[Event], stop: &CancellationToken) -> Done {
    match attempt(fw, f, events, stop).await {
        Err(Failure::Failed(e)) if events.len() > 1 => {
            tracing::warn!(follower = %f.name(), error = %e, "a batch keeps failing; one at a time");
            for ev in events {
                match attempt(fw, f, std::slice::from_ref(ev), stop).await {
                    Ok(()) => {}
                    Err(Failure::Failed(e)) => record(fw, f, ev, &e).await,
                    Err(Failure::Stop(w)) => return Done::Stop(w),
                    Err(Failure::Transient(_)) => return Done::Interrupted,
                }
            }
            Done::Ok
        }
        Err(Failure::Failed(e)) => {
            record(fw, f, &events[0], &e).await;
            Done::Ok
        }
        Ok(()) => Done::Ok,
        Err(Failure::Stop(w)) => Done::Stop(w),
        Err(Failure::Transient(_)) => Done::Interrupted,
    }
}

/// Handles until it works, fails `poison_after` times, or stops. A
/// transient failure is retried without counting; one that ends in a stop
/// comes back as `Transient`.
async fn attempt(
    fw: &Follow,
    f: &dyn Follower,
    events: &[Event],
    stop: &CancellationToken,
) -> Result<(), Failure> {
    let (mut failed, mut waited) = (0u32, 0u32);
    loop {
        let e = match f.handle(events).await {
            Ok(()) => return Ok(()),
            Err(Failure::Stop(w)) => return Err(Failure::Stop(w)),
            Err(Failure::Failed(e)) => {
                failed += 1;
                if failed >= fw.poison_after {
                    return Err(Failure::Failed(e));
                }
                e
            }
            Err(Failure::Transient(e)) => e,
        };
        waited += 1;
        tracing::debug!(follower = %f.name(), error = %e, "retrying");
        if sleep(fw.backoff.delay(waited), stop).await {
            return Err(Failure::Transient("stopped".into()));
        }
    }
}

/// Records an event given up on, on the board and in the log. Never
/// silent: if the board refuses the record, the log line stays.
async fn record(fw: &Follow, f: &dyn Follower, ev: &Event, error: &str) {
    let name = f.name();
    tracing::error!(follower = %name, event = %ev.id, %error, "giving up on an event");
    let text = format!(
        "{name} gave up on event {} ({} {} in {}) after {} tries: {error}",
        ev.id, ev.kind, ev.subject, ev.channel, fw.poison_after
    );
    let m = PostMessage {
        text,
        data: Some(serde_json::json!({"follower": name, "event": ev.id, "error": error})),
        ..PostMessage::default()
    };
    let key = format!("poison/{name}/{}", ev.id);
    if let Err(e) = board::post_once(&fw.client, &fw.notices, &m, &key).await {
        tracing::error!(follower = %name, error = %e, "could not record it on the board");
    }
}
