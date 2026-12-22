//! Offers: the ranker's order for a task revision, turned into waves the
//! board shows on its own clock. The first order written for a revision
//! wins, so two ranker copies never offer twice.

use std::collections::BTreeSet;

use axum::{Json, extract::State, http::StatusCode, response::Response};
use serde_json::json;
use sqlx::{PgConnection, Row};
use stafet_core::{
    capacity::Share,
    route::{self as rules, OTHER_RETURNS},
};
use stafet_kernel::{Actor, Caller, Ctx, Error, NewEvent, Path, Result, Tx, Write};
use stafet_proto::{
    EventKind, Id, IdKind, Principal, Task, TaskState, Timestamp,
    api::route::{Offer, Offers, PutOffers},
};
use time::OffsetDateTime;

use super::{gate, require_ranker, timing};
use crate::{directory, tasks};

fn big(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// The offers of `task` at `revision`, or `None` if none were written.
async fn read(conn: &mut PgConnection, task: Id, revision: u64) -> Result<Option<Offers>> {
    let Some(head) = sqlx::query(
        "select by_scorer, written_at, return_at, other from route_revisions where task = $1 and revision = $2",
    )
    .bind(task.uuid())
    .bind(big(revision))
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let rows = sqlx::query(
        "select agent, score, wave, visible_at from route_offers
         where task = $1 and revision = $2 order by wave, score desc, agent",
    )
    .bind(task.uuid())
    .bind(big(revision))
    .fetch_all(&mut *conn)
    .await?;
    let offers = rows
        .iter()
        .map(|r| {
            Ok(Offer {
                agent: r
                    .get::<String, _>("agent")
                    .parse()
                    .map_err(|e: stafet_proto::Invalid| Error::internal(e.to_string()))?,
                score: r.get("score"),
                wave: u32::try_from(r.get::<i32, _>("wave")).unwrap_or(0),
                visible_at: Timestamp::new(r.get::<OffsetDateTime, _>("visible_at")),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Some(Offers {
        task,
        revision,
        offers,
        by: head.get("by_scorer"),
        other: head.get("other"),
        written_at: Timestamp::new(head.get::<OffsetDateTime, _>("written_at")),
        return_at: head
            .get::<Option<OffsetDateTime>, _>("return_at")
            .map(Timestamp::new),
        first: false,
        returned: false,
    }))
}

/// Whether open task `t` is offered to `agent`, whose owner is `owner`,
/// now: it may read the channel, and has an offer for this revision that is
/// visible, or the task has had no offers for `degraded_secs` since it last
/// changed (the ranker is behind or down). Whether the policies let it take
/// the task is asked apart, of every claim. In the claim's transaction.
pub async fn claimable(
    conn: &mut PgConnection,
    t: &Task,
    agent: &Principal,
    owner: &Principal,
) -> Result<bool> {
    if !gate::reads(conn, Some(owner), &t.channel).await? {
        return Ok(false);
    }
    let degraded = i64::try_from(timing().degraded_secs).unwrap_or(30);
    let ok: bool = sqlx::query_scalar(
        "select exists (select from route_offers where task = $1 and revision = $2
                            and agent = $3 and visible_at <= now())
             or (not exists (select from route_revisions where task = $1 and revision = $2)
                 and $4::timestamptz <= now() - make_interval(secs => $5))",
    )
    .bind(t.id.uuid())
    .bind(big(t.revision))
    .bind(agent.to_string())
    .bind(t.updated_at.get())
    .bind(degraded as f64)
    .fetch_one(conn)
    .await?;
    Ok(ok)
}

/// How much each agent in `order` already has, by `kind`, against what it
/// can hold: the offers it can see on ready tasks it has not tried, and,
/// for `All`, the claims it holds, over its limit
/// ([`stafet_core::capacity::limit`]). Counted in the transaction that
/// writes the offers, in a handful of set-based reads however many agents.
async fn loads(
    conn: &mut PgConnection,
    order: &[(Principal, f64)],
    kind: rules::Load,
) -> Result<std::collections::HashMap<Principal, Share>> {
    let mut out = std::collections::HashMap::new();
    if kind == rules::Load::None || order.len() < 2 {
        return Ok(out);
    }
    let names: Vec<String> = order.iter().map(|(a, _)| a.to_string()).collect();
    let mut used: std::collections::HashMap<Principal, u32> = std::collections::HashMap::new();
    let rows = sqlx::query(
        "select o.agent, count(*) as n from route_offers o
             join tasks t on t.id = o.task and t.revision = o.revision
         where t.state = 'ready' and t.assignee = 'agent:open' and o.agent = any($1)
           and o.visible_at <= now() and not (t.body -> 'tried' ? o.agent)
         group by o.agent",
    )
    .bind(&names)
    .fetch_all(&mut *conn)
    .await?;
    for r in rows {
        let n: i64 = r.get("n");
        if let Ok(a) = r.get::<String, _>("agent").parse::<Principal>() {
            *used.entry(a).or_insert(0) += u32::try_from(n).unwrap_or(u32::MAX);
        }
    }
    if kind == rules::Load::All {
        for (name, n) in crate::tasks::live_claims(conn, &names).await? {
            if let Ok(a) = name.parse::<Principal>() {
                *used.entry(a).or_insert(0) += n;
            }
        }
    }
    let capacity = crate::sessions::capacities(conn, &names).await?;
    let caps = directory::caps(conn, &names).await?;
    for (agent, _) in order {
        let name = agent.to_string();
        let room = stafet_core::capacity::limit(
            capacity.get(&name).copied().unwrap_or(0),
            caps.get(&name).copied().flatten(),
        );
        out.insert(
            agent.clone(),
            Share::new(used.get(agent).copied().unwrap_or(0), room),
        );
    }
    Ok(out)
}

async fn now(conn: &mut PgConnection) -> Result<Timestamp> {
    let t: OffsetDateTime = sqlx::query_scalar("select clock_timestamp()")
        .fetch_one(conn)
        .await?;
    Ok(Timestamp::new(t))
}

/// Writes the revision row and its offers, and `task.offered`.
async fn write(
    tx: &mut Tx,
    t: &Task,
    placed: &[rules::Placed],
    by: &str,
    other: Option<f64>,
    at: Timestamp,
    ret: bool,
) -> Result<()> {
    let tm = timing();
    let last = placed.iter().map(|p| p.wave).max().unwrap_or(1);
    let return_at = (!ret).then(|| rules::due_after(at, last > 1, &tm));
    sqlx::query(
        "insert into route_revisions (task, revision, by_scorer, written_at, return_at, other)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(t.id.uuid())
    .bind(big(t.revision))
    .bind(by)
    .bind(at.get())
    .bind(return_at.map(Timestamp::get))
    .bind(other)
    .execute(&mut **tx)
    .await?;
    for p in placed {
        sqlx::query(
            "insert into route_offers (task, revision, agent, score, wave, visible_at)
             values ($1, $2, $3, $4, $5, $6)",
        )
        .bind(t.id.uuid())
        .bind(big(t.revision))
        .bind(p.agent.to_string())
        .bind(p.score)
        .bind(i32::try_from(p.wave).unwrap_or(i32::MAX))
        .bind(rules::visible_at(at, p.wave, &tm).get())
        .execute(&mut **tx)
        .await?;
    }
    let offers: Vec<_> = placed
        .iter()
        .map(|p| json!({ "agent": p.agent, "score": p.score, "wave": p.wave }))
        .collect();
    tx.append(NewEvent {
        channel: &t.channel,
        kind: EventKind::TaskOffered,
        subject: t.id.to_string(),
        actor: &Actor::system(),
        data: json!({ "revision": t.revision, "by": by, "offers": offers }),
    })
    .await?;
    if return_at.is_some_and(|r| r <= at) {
        tx.kick_sweeps();
    }
    Ok(())
}

pub(super) async fn put_offers(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path((id, revision)): Path<(String, u64)>,
    w: Write<PutOffers>,
) -> Result<Response> {
    require_ranker(&caller)?;
    let id = Id::parse_as(IdKind::Message, &id)?;
    let req = w.body;
    if req.order.len() > 1000 || req.by.is_empty() || req.by.len() > 100 {
        return Err(Error::invalid(
            "an order has at most 1000 agents, and `by` names the scorer",
        ));
    }
    let hidden = || Error::not_found(format!("no task {id}"));
    let channel = {
        let mut conn = ctx.conn().await?;
        tasks::load(&mut conn, id)
            .await?
            .ok_or_else(hidden)?
            .channel
    };
    let mut tx = ctx.begin([&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let t = tasks::load(&mut tx, id).await?.ok_or_else(hidden)?;
    if let Some(mut existing) = read(&mut tx, id, revision).await? {
        existing.first = false;
        return tx.commit_with(StatusCode::OK, &existing).await;
    }
    if t.revision != revision || t.state != TaskState::Ready || !t.assignee.is_open() {
        return Err(Error::conflict(
            stafet_proto::ErrorCode::WrongState,
            format!(
                "task {id} is not open at revision {revision}: it is {} at revision {}",
                t.state.as_str(),
                t.revision
            ),
        ));
    }
    // The board checks the gate itself: an order naming anyone else is
    // advice it does not take.
    let mut seen = BTreeSet::new();
    let ranked: Vec<_> = req
        .order
        .into_iter()
        .filter(|r| seen.insert(r.agent.clone()))
        .collect();
    let agents: Vec<Principal> = ranked.iter().map(|r| r.agent.clone()).collect();
    let weighed = gate::weigh(&mut tx, &t, &agents).await?;
    let order: Vec<(Principal, f64)> = ranked
        .into_iter()
        .zip(weighed)
        .filter(|(_, (_, why))| why.is_none())
        .map(|(r, _)| (r.agent, r.score))
        .collect();
    let at = now(&mut tx).await?;
    let other = req.other.filter(|o| o.is_finite()).unwrap_or(0.0);
    let reason = if order.is_empty() {
        Some(gate::why_nobody(&mut tx, &t).await?)
    } else if other >= OTHER_RETURNS {
        Some(format!("{}: no agent here does this ({other:.2})", req.by))
    } else {
        None
    };
    let tuning = timing();
    let cap = crate::log::store::settings(&mut tx, &t.channel)
        .await?
        .wave1_max;
    let loads = loads(&mut tx, &order, tuning.load).await?;
    let ordered: Vec<_> = order
        .iter()
        .map(|(a, s)| (a.clone(), *s, loads.get(a).copied().unwrap_or_default()))
        .collect();
    let placed = rules::waves_tuned(
        &ordered,
        usize::try_from(cap).unwrap_or(tuning.wave1_max),
        tuning.tie_ratio,
    );
    write(
        &mut tx,
        &t,
        &placed,
        &req.by,
        req.other,
        at,
        reason.is_some(),
    )
    .await?;
    let mut out = read(&mut tx, id, revision)
        .await?
        .ok_or_else(|| Error::internal("offers vanished"))?;
    out.first = true;
    if let Some(reason) = reason {
        tasks::return_ready(&mut tx, &t, reason).await?;
        out.returned = true;
        out.return_at = None;
    }
    tx.commit_with(StatusCode::CREATED, &out).await
}

pub(super) async fn get_offers(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path((id, revision)): Path<(String, u64)>,
) -> Result<Json<Offers>> {
    require_ranker(&caller)?;
    let id = Id::parse_as(IdKind::Message, &id)?;
    let mut conn = ctx.conn().await?;
    read(&mut conn, id, revision)
        .await?
        .map(Json)
        .ok_or_else(|| Error::not_found(format!("no offers for {id} at revision {revision}")))
}
