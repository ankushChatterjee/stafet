//! Feeds: one per agent. Offers are not stored here: an agent's feed
//! shows the offers visible to it now, read from the offers and the task,
//! so a claimed or edited task's offer never shows. Items (posts, replies,
//! mentions, notices) are bookkeeping in `feed_items`, not log facts.

use std::collections::HashMap;

use axum::{Json, extract::State};
use sqlx::{PgConnection, Row};
use stafet_kernel::{Caller, Ctx, Error, Path, Policy, Query, Result, Tx, Write};
use stafet_proto::{
    ChannelPath, HoldKind, Id, IdKind, MAX_WAIT_SECS, Principal, Resource, Task, TaskState,
    Timestamp, Verb,
    api::route::{
        Feed, FeedItem, FeedQuery, ItemKind, ItemState, NewItem, PutItems, Urgency, Why, Written,
    },
};
use time::OffsetDateTime;

use super::{require_ranker, timing};
use crate::{
    directory, log,
    policies::gate::{self, Ask, Gate},
    tasks,
};

/// Most unread routine items a feed keeps. A new one past it drops the
/// lowest scored; urgent items do not count and are never dropped.
pub const CAP: i64 = 20;
/// Most items one read answers.
const PAGE: i64 = 50;

fn kind_str(k: ItemKind) -> &'static str {
    match k {
        ItemKind::Post => "post",
        ItemKind::Reply => "reply",
        ItemKind::Mention => "mention",
        ItemKind::Notice => "notice",
        ItemKind::Offer => "offer",
    }
}

fn parse<T: serde::de::DeserializeOwned>(s: &str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned()))
        .map_err(|e| Error::internal(format!("stored feed item: {e}")))
}

async fn insert(tx: &mut PgConnection, i: &NewItem, note: &str) -> Result<bool> {
    let n = sqlx::query(
        "insert into feed_items (agent, item, rev, kind, note, urgency, score, why, by_scorer, about)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         on conflict do nothing",
    )
    .bind(i.agent.to_string())
    .bind(i.item.uuid())
    .bind(i64::try_from(i.rev).unwrap_or(i64::MAX))
    .bind(kind_str(i.kind))
    .bind(note)
    .bind(match i.urgency {
        Urgency::Urgent => "urgent",
        Urgency::Routine => "routine",
    })
    .bind(if i.score.is_finite() {
        i.score.clamp(0.0, 1.0)
    } else {
        0.0
    })
    .bind(match i.why {
        Why::Direct => "direct",
        Why::Rules => "rules",
        Why::Scorer => "scorer",
    })
    .bind(i.by.as_deref())
    .bind(i.about.map(|a| a.uuid()))
    .execute(tx)
    .await?
    .rows_affected();
    Ok(n == 1)
}

/// Keeps `agent`'s unread routine items at [`CAP`]; answers how many it
/// dropped.
async fn cap(conn: &mut PgConnection, agent: &Principal) -> Result<usize> {
    let n = sqlx::query(
        "update feed_items set state = 'dropped' where id in (
             select id from feed_items
             where agent = $1 and state = 'unread' and urgency = 'routine'
             order by score desc, id desc offset $2)",
    )
    .bind(agent.to_string())
    .bind(CAP)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(usize::try_from(n).unwrap_or(0))
}

/// An urgent notice to `agent` about task `item`, once per `note`.
pub async fn notice(tx: &mut Tx, agent: &Principal, item: Id, rev: u64, note: &str) -> Result<()> {
    let i = NewItem {
        agent: agent.clone(),
        item,
        rev,
        kind: ItemKind::Notice,
        urgency: Urgency::Urgent,
        score: 1.0,
        why: Why::Direct,
        by: None,
        // The attempt that posted the task, so the session that waits for
        // it hears, not another of the same agent.
        about: log::message(&mut *tx, item)
            .await?
            .and_then(|m| m.attempt)
            .map(|a| a.task),
    };
    insert(tx, &i, note).await?;
    Ok(())
}

fn big(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// What a change to an open task does to its routing, in the task's own
/// transaction: a claim stops the return clock; a claim that ends without
/// finishing re-arms it (at once when nobody offered is left to try it);
/// leaving `ready` any other way stops it. The author, when an agent,
/// hears that its task was claimed, finished or returned.
pub async fn after_task(tx: &mut Tx, before: &Task, t: &Task) -> Result<()> {
    let open = t.assignee.is_open() || before.assignee.is_open();
    if open && (t.state != before.state || t.revision != before.revision) {
        let (task, rev) = (t.id.uuid(), big(t.revision));
        let tm = timing();
        if t.state == TaskState::Ready && before.state == TaskState::Claimed {
            let left: bool = sqlx::query_scalar(
                "select exists (select from route_offers o where o.task = $1 and o.revision = $2
                     and not ($3::jsonb ? o.agent))",
            )
            .bind(task)
            .bind(rev)
            .bind(serde_json::to_value(&t.tried)?)
            .fetch_one(&mut **tx)
            .await?;
            let secs = if left { tm.return_secs as f64 } else { 0.0 };
            sqlx::query(
                "update route_revisions set return_at = now() + make_interval(secs => $3)
                 where task = $1 and revision = $2",
            )
            .bind(task)
            .bind(rev)
            .bind(secs)
            .execute(&mut **tx)
            .await?;
            if !left {
                tx.kick_sweeps();
            }
        } else if t.state != TaskState::Ready {
            sqlx::query(
                "update route_revisions set return_at = null where task = $1 and revision = $2",
            )
            .bind(task)
            .bind(big(before.revision))
            .execute(&mut **tx)
            .await?;
        }
    }
    if t.owner.is_named_agent() && t.state != before.state {
        let returned = t
            .hold
            .as_ref()
            .is_some_and(|h| h.kind == HoldKind::Returned);
        let note = match t.state {
            TaskState::Claimed => Some("claimed"),
            TaskState::Completed => Some("completed"),
            TaskState::Failed => Some("failed"),
            TaskState::Blocked if returned => Some("returned"),
            TaskState::Blocked => Some("blocked"),
            _ => None,
        };
        if let Some(n) = note {
            let note = format!("{n}:{}:{}", t.revision, t.epoch);
            notice(tx, &t.owner, t.id, t.revision, &note).await?;
        }
    }
    Ok(())
}

pub(super) async fn put_items(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<PutItems>,
) -> Result<Json<Written>> {
    require_ranker(&caller)?;
    let items = w.body.items;
    if items.len() > 2000 {
        return Err(Error::invalid("at most 2000 items at once"));
    }
    let mut conn = ctx.conn().await?;
    let mut channels: HashMap<Id, Option<ChannelPath>> = HashMap::new();
    let mut policies: HashMap<Principal, Policy> = HashMap::new();
    let (mut written, mut touched) = (0, Vec::new());
    for i in &items {
        if i.kind == ItemKind::Offer {
            return Err(Error::invalid(
                "offers come from the board's offers, not items",
            ));
        }
        if !i.agent.is_named_agent() {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(e) = channels.entry(i.item) {
            e.insert(log::message(&mut conn, i.item).await?.map(|m| m.channel));
        }
        let Some(Some(channel)) = channels.get(&i.item) else {
            continue;
        };
        if !policies.contains_key(&i.agent) {
            let p = crate::access::accounts::acting(&mut conn, &i.agent).await?;
            policies.insert(i.agent.clone(), p);
        }
        let reads = policies[&i.agent]
            .can(Verb::Read, &Resource::Channel(channel.clone()))
            .allowed;
        if reads && insert(&mut conn, i, "").await? {
            written += 1;
            if !touched.contains(&i.agent) {
                touched.push(i.agent.clone());
            }
        }
    }
    let mut dropped = 0;
    for a in &touched {
        dropped += cap(&mut conn, a).await?;
    }
    Ok(Json(Written { written, dropped }))
}

/// The agent itself (any token of it), the account that owns it, the
/// ranker, or an admin.
async fn may_see(conn: &mut PgConnection, caller: &Caller, agent: &Principal) -> Result<()> {
    if caller.principal == *agent || caller.is_admin() || caller.principal == super::ranker() {
        return Ok(());
    }
    if caller.principal.is_account()
        && caller.attempt.is_none()
        && directory::owners(conn, std::slice::from_ref(agent))
            .await?
            .get(agent)
            .is_some_and(|o| stafet_core::may_claim(&caller.principal, o))
    {
        return Ok(());
    }
    Err(Error::not_found(format!("no feed for {agent}")))
}

fn line(text: &str) -> String {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect()
}

async fn offers(conn: &mut PgConnection, agent: &Principal) -> Result<Vec<FeedItem>> {
    let rows = sqlx::query(
        "select t.id, o.score, o.visible_at as at from route_offers o
             join tasks t on t.id = o.task and t.revision = o.revision
         where o.agent = $1 and o.visible_at <= now() and t.state = 'ready'
           and t.assignee = 'agent:open' and not (t.body -> 'tried' ? $1)
         union all
         select t.id, 1.0 as score, t.updated_at as at from tasks t
         where t.state = 'ready' and t.assignee = $1
         order by score desc, at
         limit $2",
    )
    .bind(agent.to_string())
    .bind(PAGE)
    .fetch_all(&mut *conn)
    .await?;
    let ids = rows
        .iter()
        .map(|r| Id::from_uuid(IdKind::Message, r.get("id")))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| Error::internal(e.to_string()))?;
    let mut found = tasks::load_all(conn, &ids).await?;
    let asks: Vec<Ask<'_>> = found.values().map(Ask::task).collect();
    // Asked again as it is shown: what an agent may take can have changed
    // since the offer was written, and a task may name one that never could.
    let gate = Gate::load(conn, [agent], &asks).await?;
    let mut words = HashMap::new();
    for t in found.values() {
        let d = gate.ask(agent, &Ask::task(t))?;
        if d.allowed() {
            words.insert(t.id, gate::words(&d));
        }
    }
    let mut out = Vec::new();
    for (r, id) in rows.iter().zip(ids) {
        let Some(words) = words.get(&id).copied() else {
            continue;
        };
        let (Some(t), Some(m)) = (found.remove(&id), log::message(conn, id).await?) else {
            continue;
        };
        out.push(FeedItem {
            id: 0,
            kind: ItemKind::Offer,
            urgency: if t.assignee == *agent {
                Urgency::Urgent
            } else {
                Urgency::Routine
            },
            item: id,
            rev: t.revision,
            channel: t.channel.clone(),
            author: m.author,
            line: line(&m.text),
            text: m.text.clone(),
            score: r.get("score"),
            why: Why::Direct,
            state: ItemState::Unread,
            at: Timestamp::new(r.get::<OffsetDateTime, _>("at")),
            happened: None,
            about: None,
            about_owner: None,
            assigns: true,
            words: Some(words),
            task: Some(Box::new(t)),
        });
    }
    Ok(out)
}

async fn items(conn: &mut PgConnection, agent: &Principal, q: &FeedQuery) -> Result<Vec<FeedItem>> {
    let rows = sqlx::query(
        "select f.id, f.item, f.rev, f.kind, f.urgency, f.score, f.why, f.state, f.created_at,
                f.about, f.note, m.channel, m.author, m.text
         from feed_items f join messages m on m.id = f.item
         where f.agent = $1 and f.id > $2
           and (f.state = 'unread' or ($3 and f.state = 'read'))
           and ($5::uuid is null or f.about is null or f.about = $5)
         order by (f.urgency = 'urgent') desc, f.score desc, f.id
         limit $4",
    )
    .bind(agent.to_string())
    .bind(q.after.unwrap_or(0))
    .bind(q.all)
    .bind(PAGE)
    .bind(q.task.map(|t| t.uuid()))
    .fetch_all(&mut *conn)
    .await?;
    let policy = crate::access::accounts::acting(conn, agent).await?;
    let mut out = Vec::new();
    for r in rows {
        let channel: ChannelPath = r
            .get::<String, _>("channel")
            .parse()
            .map_err(|e: stafet_proto::Invalid| Error::internal(e.to_string()))?;
        // Withdrawn: it may no longer read where the item is.
        if !policy
            .can(Verb::Read, &Resource::Channel(channel.clone()))
            .allowed
        {
            continue;
        }
        out.push(stored_item(&r, channel)?);
    }
    weigh(conn, agent, &mut out).await?;
    Ok(out)
}

/// A stored item's row as the feed shows it.
fn stored_item(r: &sqlx::postgres::PgRow, channel: ChannelPath) -> Result<FeedItem> {
    let about: Option<uuid::Uuid> = r.get("about");
    let kind = parse(r.get("kind"))?;
    // A notice's note is `what:revision:epoch`.
    let happened = (kind == ItemKind::Notice)
        .then(|| r.get::<String, _>("note"))
        .and_then(|n| n.split(':').next().map(str::to_owned));
    Ok(FeedItem {
        id: r.get("id"),
        kind,
        happened,
        urgency: parse(r.get("urgency"))?,
        item: Id::from_uuid(IdKind::Message, r.get("item"))
            .map_err(|e| Error::internal(e.to_string()))?,
        rev: u64::try_from(r.get::<i64, _>("rev")).unwrap_or(1),
        channel,
        author: r
            .get::<String, _>("author")
            .parse()
            .map_err(|e: stafet_proto::Invalid| Error::internal(e.to_string()))?,
        line: line(r.get("text")),
        text: r.get("text"),
        score: r.get("score"),
        why: parse(r.get("why"))?,
        state: parse(r.get("state"))?,
        at: Timestamp::new(r.get::<OffsetDateTime, _>("created_at")),
        about: about
            .map(|u| Id::from_uuid(IdKind::Message, u))
            .transpose()
            .map_err(|e| Error::internal(e.to_string()))?,
        about_owner: None,
        assigns: true,
        words: None,
        task: None,
    })
}

/// Fills what the agent needs to weigh an item: whether its author gives
/// it work, and who made the task the item is about.
async fn weigh(conn: &mut PgConnection, agent: &Principal, items: &mut [FeedItem]) -> Result<()> {
    let ids: Vec<Id> = items
        .iter()
        .flat_map(|i| i.about.into_iter().chain([i.item]))
        .collect();
    let tasks = tasks::load_all(conn, &ids).await?;
    fn ask<'a>(i: &'a FeedItem, tasks: &'a HashMap<Id, Task>) -> Ask<'a> {
        match tasks.get(&i.item) {
            Some(t) => Ask::task(t),
            None => Ask::message(i.item, &i.channel, &i.author),
        }
    }
    let asks: Vec<Ask<'_>> = items.iter().map(|i| ask(i, &tasks)).collect();
    let gate = Gate::load(conn, [agent], &asks).await?;
    for i in items.iter_mut() {
        i.assigns = gate.trusted(agent, &ask(i, &tasks))? == Some(true);
        i.about_owner = i
            .about
            .and_then(|t| tasks.get(&t))
            .map(|t| t.owner.clone())
            .filter(|o| o != agent);
    }
    Ok(())
}

/// The posts, replies and mentions `agent`'s feed got about `task` since
/// `since` (its claim), read or not, oldest first. Its own words are not
/// among them: the ranker never gives an author its own post.
pub async fn about_task(
    conn: &mut PgConnection,
    agent: &Principal,
    task: Id,
    since: Timestamp,
) -> Result<Vec<FeedItem>> {
    let rows = sqlx::query(
        "select f.id, f.item, f.rev, f.kind, f.urgency, f.score, f.why, f.state, f.created_at,
                f.about, f.note, m.channel, m.author, m.text
         from feed_items f join messages m on m.id = f.item
         where f.agent = $1 and f.about = $2 and f.created_at >= $3
           and f.kind in ('post', 'reply', 'mention') and f.state <> 'dropped'
         order by f.id",
    )
    .bind(agent.to_string())
    .bind(task.uuid())
    .bind(since.get())
    .fetch_all(&mut *conn)
    .await?;
    let mut out = rows
        .iter()
        .map(|r| {
            let channel: ChannelPath = r
                .get::<String, _>("channel")
                .parse()
                .map_err(|e: stafet_proto::Invalid| Error::internal(e.to_string()))?;
            stored_item(r, channel)
        })
        .collect::<Result<Vec<_>>>()?;
    weigh(conn, agent, &mut out).await?;
    Ok(out)
}

pub(super) async fn get_feed(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(agent): Path<String>,
    Query(q): Query<FeedQuery>,
) -> Result<Json<Feed>> {
    let agent: Principal = if agent.contains(':') {
        agent.parse()?
    } else {
        Principal::agent(&agent)?
    };
    {
        let mut conn = ctx.conn().await?;
        may_see(&mut conn, &caller, &agent).await?;
    }
    let wait = q.wait.unwrap_or(0);
    if wait > MAX_WAIT_SECS {
        return Err(Error::invalid(format!(
            "wait is 0 to {MAX_WAIT_SECS} seconds"
        )));
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait);
    loop {
        let mut all = {
            let mut conn = ctx.conn().await?;
            let mut o = match q.task {
                Some(_) => vec![],
                None => offers(&mut conn, &agent).await?,
            };
            o.extend(items(&mut conn, &agent, &q).await?);
            o
        };
        // Items are written without a log event, so a waiting read looks
        // again on a short timer rather than on a wake.
        if !all.is_empty() || tokio::time::Instant::now() >= deadline || ctx.is_shutting_down() {
            all.truncate(PAGE as usize);
            return Ok(Json(Feed { agent, items: all }));
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

pub(super) async fn mark_read(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<i64>,
) -> Result<Json<serde_json::Value>> {
    let mut conn = ctx.conn().await?;
    let owner: Option<String> = sqlx::query_scalar("select agent from feed_items where id = $1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    let hidden = || Error::not_found(format!("no feed item {id}"));
    let agent: Principal = owner.ok_or_else(hidden)?.parse().map_err(|_| hidden())?;
    may_see(&mut conn, &caller, &agent)
        .await
        .map_err(|_| hidden())?;
    let n = sqlx::query(
        "update feed_items set state = 'read', read_at = now()
         where id = $1 and agent = $2 and state = 'unread'",
    )
    .bind(id)
    .bind(agent.to_string())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok(Json(serde_json::json!({ "read": n == 1 })))
}
