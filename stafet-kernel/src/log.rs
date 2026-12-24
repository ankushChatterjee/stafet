//! The log: every change is an event in a channel, and readers follow it by
//! cursor. A cursor is `(xid, gid)`: the writing transaction's ID and a
//! global sequence. Readers only see events older than every transaction
//! still open, so an event can never commit behind a reader's cursor.

use serde_json::Value;
use sqlx::{PgConnection, Row, postgres::PgRow};
use stafet_proto::{ChannelPath, Cursor, EventKind, Id, IdKind, Principal, Timestamp};
use time::OffsetDateTime;

use crate::{Error, Result};

/// Who did something: the principal, and the runner session it acted
/// through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub principal: Principal,
    pub via: Option<Id>,
    /// The account acting: the principal itself if it is one, an agent's
    /// owner, a hook's maker; none for the board's own. Recorded as the
    /// opener of a channel it first writes in.
    pub account: Option<Principal>,
    /// The attempt acting, for an attempt token.
    pub attempt: Option<crate::Attempt>,
}

impl Actor {
    /// The server itself, for what clocks and sweeps do.
    pub fn system() -> Self {
        Self {
            principal: Principal::agent("stafet").expect("a valid name"),
            via: None,
            account: None,
            attempt: None,
        }
    }
}

/// An event to append. `subject` is the ID the event is about.
#[derive(Debug, Clone)]
pub struct NewEvent<'a> {
    pub channel: &'a ChannelPath,
    pub kind: EventKind,
    pub subject: String,
    pub actor: &'a Actor,
    pub data: Value,
}

/// An event as stored.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEvent {
    pub id: Id,
    pub cursor: Cursor,
    pub channel: ChannelPath,
    pub seq: i64,
    pub kind: EventKind,
    pub subject: String,
    pub actor: Principal,
    pub via: Option<Id>,
    pub at: Timestamp,
    pub data: Value,
}

/// Which events a reader wants.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// A channel and everything under it.
    pub under: Option<ChannelPath>,
    /// Empty means every kind.
    pub kinds: Vec<EventKind>,
}

/// A page of events, and where to read from next. `next` can be past the
/// last event returned: it covers what was scanned and filtered out too.
#[derive(Debug, Clone)]
pub struct Page {
    pub events: Vec<LogEvent>,
    pub next: Cursor,
}

const APPEND: &str = "
    with head as (
        insert into channel_heads (channel, seq, last_at)
        values ($1, 1, clock_timestamp())
        on conflict (channel) do update
            set seq = channel_heads.seq + 1, last_at = excluded.last_at
        returning seq, last_at
    ),
    -- The first event makes the channel exist: record who opened it, once.
    opened as (
        insert into channel_openers (channel, opener, opened_at)
        select $1, $8, head.last_at from head where head.seq = 1
        on conflict (channel) do nothing
    )
    insert into events (xid, id, channel, seq, kind, subject, actor, via, at, data)
    select pg_current_xact_id()::text::bigint + (select xid_offset from kernel_state),
           $2, $1, head.seq, $3, $4, $5, $6, head.last_at, $7
    from head
    returning gid, xid, seq, at";

/// Appends inside a transaction that holds the channel's lock; only
/// `Tx::append` calls this, which checks that.
pub(crate) async fn append(conn: &mut PgConnection, e: NewEvent<'_>) -> Result<LogEvent> {
    let id = Id::new(IdKind::Event);
    let row = sqlx::query(APPEND)
        .bind(e.channel.as_str())
        .bind(id.uuid())
        .bind(e.kind.as_str())
        .bind(&e.subject)
        .bind(e.actor.principal.to_string())
        .bind(e.actor.via.as_ref().map(ToString::to_string))
        .bind(&e.data)
        .bind(e.actor.account.as_ref().map(ToString::to_string))
        .fetch_one(conn)
        .await?;
    Ok(LogEvent {
        id,
        cursor: cursor(row.get("xid"), row.get("gid")),
        channel: e.channel.clone(),
        seq: row.get("seq"),
        kind: e.kind,
        subject: e.subject,
        actor: e.actor.principal.clone(),
        via: e.actor.via,
        at: Timestamp::new(row.get::<OffsetDateTime, _>("at")),
        data: e.data,
    })
}

const READ: &str = "
    with f as (
        select pg_snapshot_xmin(pg_current_snapshot())::text::bigint + xid_offset as xmin
        from kernel_state
    )
    select f.xmin, e.* from f left join lateral (
        select gid, xid, id, channel, seq, kind, subject, actor, via, at, data
        from events e
        where (e.xid, e.gid) > ($1, $2) and e.xid < f.xmin
          and ($3::text is null or e.channel = $3 or starts_with(e.channel, $3 || '/'))
          and (cardinality($4::text[]) = 0 or e.kind = any($4))
        order by e.xid, e.gid
        limit $5
    ) e on true";

/// Events after `after` that every open transaction is newer than, oldest
/// first. One statement, so it holds a connection only while it runs.
pub async fn read(
    conn: &mut PgConnection,
    after: Cursor,
    filter: &Filter,
    limit: i64,
) -> Result<Page> {
    let rows = sqlx::query(READ)
        .bind(xid_i64(after.xid)?)
        .bind(after.gid)
        .bind(filter.under.as_ref().map(ChannelPath::as_str))
        .bind(filter.kinds.iter().map(|k| k.as_str()).collect::<Vec<_>>())
        .bind(limit)
        .fetch_all(conn)
        .await?;
    let xmin: i64 = rows.first().map(|r| r.get("xmin")).unwrap_or(0);
    let mut events = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.try_get::<Option<i64>, _>("gid")?.is_some() {
            events.push(from_row(row)?);
        }
    }
    let next = match events.last() {
        Some(last) if events.len() as i64 >= limit => last.cursor,
        // Fewer than asked: everything below xmin was scanned.
        last => {
            let seen = last.map_or(after, |e| e.cursor);
            seen.max(horizon(xmin))
        }
    };
    Ok(Page { events, next })
}

/// The cursor of "now": everything visible so far is behind it, and
/// nothing that commits later can be.
pub async fn end(conn: &mut PgConnection) -> Result<Cursor> {
    let xmin: i64 = sqlx::query_scalar(
        "select pg_snapshot_xmin(pg_current_snapshot())::text::bigint + xid_offset
         from kernel_state",
    )
    .fetch_one(conn)
    .await?;
    Ok(horizon(xmin))
}

/// Just before transaction `xmin`: every transaction older than it has ended.
fn horizon(xmin: i64) -> Cursor {
    Cursor::new(u64::try_from(xmin - 1).unwrap_or(0), i64::MAX)
}

fn cursor(xid: i64, gid: i64) -> Cursor {
    Cursor::new(u64::try_from(xid).unwrap_or(0), gid)
}

fn xid_i64(xid: u64) -> Result<i64> {
    i64::try_from(xid).map_err(|_| Error::invalid("that cursor is past the end of the log"))
}

fn from_row(row: &PgRow) -> Result<LogEvent> {
    let bad = |what: &str, e: stafet_proto::Invalid| Error::internal(format!("stored {what}: {e}"));
    let via: Option<String> = row.get("via");
    Ok(LogEvent {
        id: Id::from_uuid(IdKind::Event, row.get("id")).map_err(|e| bad("event id", e))?,
        cursor: cursor(row.get("xid"), row.get("gid")),
        channel: row
            .get::<String, _>("channel")
            .parse()
            .map_err(|e| bad("channel", e))?,
        seq: row.get("seq"),
        kind: row
            .get::<String, _>("kind")
            .parse()
            .map_err(|e| bad("kind", e))?,
        subject: row.get("subject"),
        actor: row
            .get::<String, _>("actor")
            .parse()
            .map_err(|e| bad("actor", e))?,
        // Rows from before sessions name a runner: no session.
        via: via.and_then(|v| Id::parse_as(IdKind::Session, &v).ok()),
        at: Timestamp::new(row.get::<OffsetDateTime, _>("at")),
        data: row.get("data"),
    })
}

/// A channel and where its log has got to.
#[derive(Debug, Clone)]
pub struct Head {
    pub channel: ChannelPath,
    pub seq: i64,
    pub last_at: Timestamp,
    /// The account that first wrote here, and when (the database's time).
    /// `None` for a channel older than the record.
    pub opener: Option<Principal>,
    pub opened_at: Option<Timestamp>,
}

/// Channels that have had an event, at or under `under`, by path.
pub async fn heads(conn: &mut PgConnection, under: Option<&ChannelPath>) -> Result<Vec<Head>> {
    let rows = sqlx::query(
        "select h.channel, h.seq, h.last_at, o.opener, o.opened_at
         from channel_heads h left join channel_openers o on o.channel = h.channel
         where $1::text is null or h.channel = $1 or starts_with(h.channel, $1 || '/')
         order by h.channel",
    )
    .bind(under.map(ChannelPath::as_str))
    .fetch_all(conn)
    .await?;
    rows.iter()
        .map(|r| {
            Ok(Head {
                channel: r
                    .get::<String, _>("channel")
                    .parse()
                    .map_err(|e| Error::internal(format!("stored channel: {e}")))?,
                seq: r.get("seq"),
                last_at: Timestamp::new(r.get::<OffsetDateTime, _>("last_at")),
                opener: r
                    .get::<Option<String>, _>("opener")
                    .map(|o| o.parse())
                    .transpose()
                    .map_err(|e| Error::internal(format!("stored opener: {e}")))?,
                opened_at: r
                    .get::<Option<OffsetDateTime>, _>("opened_at")
                    .map(Timestamp::new),
            })
        })
        .collect()
}

/// After a restore from `pg_dump`, the database's transaction IDs can be
/// lower than those stored with events, which would hide every new event
/// behind old cursors. Shifts new IDs past the stored ones. `migrate` runs
/// it at start, under its lock, before the copy serves.
pub async fn fix_xid_offset(conn: &mut PgConnection) -> Result<Option<i64>> {
    let shift: Option<i64> = sqlx::query_scalar(
        "update kernel_state set xid_offset = s.max_xid + 1 - s.xmax
         from (select (select coalesce(max(xid), 0) from events) as max_xid,
                      pg_snapshot_xmax(pg_current_snapshot())::text::bigint as xmax) s
         where s.max_xid >= s.xmax + kernel_state.xid_offset
         returning kernel_state.xid_offset",
    )
    .fetch_optional(conn)
    .await?;
    Ok(shift)
}
