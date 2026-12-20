//! `POST /tasks/claim`: the best ready task for any of the agents given:
//! a task named for one of them, or an open task with an offer to one of
//! them that is visible now, highest score first, then oldest.
//!
//! Candidates are picked without locks. Each
//! is then tried in a transaction holding the agent's lock and the
//! channel's, where the rule checks it again and the concurrency limit;
//! on a loss the next one is tried. With `wait`, the request sleeps on the
//! waker, holding no connection, until a task event could change the answer.

use std::{sync::Arc, time::Duration};

use axum::{Extension, Json, extract::State};
use sqlx::{Postgres, QueryBuilder, Row};
use stafet_core::{self as core, Command};
use stafet_kernel::{Attempt, Caller, Ctx, Error, Result};
use stafet_proto::{
    Agent, ChannelPath, ErrorCode, EventKind, Id, IdKind, MAX_WAIT_SECS, Principal, PrincipalKind,
    Ran,
    api::tasks::{ClaimRequest, ClaimResponse},
};

use super::{Shared, actions::TOKEN_GRACE, store};
use crate::{
    access::tokens::{self, Mint, TokenKind},
    directory,
};

/// Candidates read per round. More than one, so a loss rarely needs
/// another read.
const CANDIDATES: i64 = 16;

/// Most agents one claim names.
const MAX_AGENTS: usize = 100;

/// A person's claim has no lease; its token lasts this long.
const PERSON_TOKEN_SECS: u64 = 24 * 3600;

pub(super) async fn claim(
    State(ctx): State<Ctx>,
    Extension(shared): Extension<Arc<Shared>>,
    caller: Caller,
    stafet_kernel::Json(req): stafet_kernel::Json<ClaimRequest>,
) -> Result<Json<ClaimResponse>> {
    if caller.attempt.is_some() {
        return Err(Error::forbidden("an attempt token cannot claim"));
    }
    let agents = allowed(&ctx, &caller, &req).await?;
    {
        let mut conn = ctx.conn().await?;
        directory::touch(&mut conn, &agents).await?;
    }
    let wait = req.wait.unwrap_or(0);
    if wait > MAX_WAIT_SECS {
        return Err(Error::invalid(format!(
            "wait is 0 to {MAX_WAIT_SECS} seconds"
        )));
    }
    let wait = Duration::from_secs(wait);
    let deadline = tokio::time::Instant::now() + wait;
    let under = req.under.clone();
    let found = ctx
        .wait_until(
            deadline,
            |w| {
                // Any task change but a claim, or word of what runs it, can make one claimable: a
                // task readied, or a slot freed under the agent's limit.
                w.touched.iter().any(|t| {
                    t.kind.is_task()
                        && !matches!(t.kind, EventKind::TaskClaimed | EventKind::TaskRunning)
                        && under.as_ref().is_none_or(|u| u.covers(&t.channel))
                })
            },
            || try_claim(&ctx, &shared, &caller, &agents, &req),
        )
        .await?;
    Ok(Json(found.unwrap_or(ClaimResponse {
        task: None,
        token: None,
        agent: None,
    })))
}

/// Who the claim is for: the caller itself, or agents a runner may host.
async fn allowed(ctx: &Ctx, caller: &Caller, req: &ClaimRequest) -> Result<Vec<Principal>> {
    if req.agents.len() > MAX_AGENTS {
        return Err(Error::invalid(format!(
            "a claim names at most {MAX_AGENTS} agents"
        )));
    }
    if req.agents.is_empty() {
        return match caller.principal.kind() {
            PrincipalKind::Agent | PrincipalKind::User => Ok(vec![caller.principal.clone()]),
            _ => Err(Error::invalid("name the agents to claim for")),
        };
    }
    let mut conn = ctx.conn().await?;
    for a in &req.agents {
        let ok = *a == caller.principal
            || (caller.principal.kind() == PrincipalKind::Runner
                && directory::may_host(&mut conn, caller, a).await?);
        if !ok {
            return Err(
                Error::forbidden(format!("{} may not claim for {a}", caller.principal))
                    .with_hint("a runner claims for agents of its owner, or of a pool it may host"),
            );
        }
    }
    Ok(req.agents.clone())
}

struct Candidate {
    id: Id,
    channel: ChannelPath,
    agent: Principal,
}

/// Ready tasks for `agents`, best first, read without locks: those named
/// for them, open tasks with a visible offer to them, open tasks in a
/// channel that dispatches as a queue, oldest first, and open tasks the
/// ranker has left without offers too long (any of them may try; the
/// claim checks the gate).
async fn candidates(ctx: &Ctx, agents: &[Principal], req: &ClaimRequest) -> Result<Vec<Candidate>> {
    let names: Vec<String> = agents.iter().map(ToString::to_string).collect();
    let degraded = super::super::route::timing().degraded_secs as f64;
    let mut b: QueryBuilder<Postgres> = QueryBuilder::new(
        "select t.id, t.channel, c.agent as assignee from (
             select t.id, t.assignee as agent, 2.0 as score from tasks t
             where t.state = 'ready' and t.assignee = any(",
    );
    b.push_bind(names.clone()).push(
        ")
             union all
             select o.task, o.agent, o.score from route_offers o
                 join tasks t on t.id = o.task and t.revision = o.revision
             where t.state = 'ready' and t.assignee = 'agent:open' and o.agent = any(",
    );
    b.push_bind(names.clone()).push(
        ") and o.visible_at <= now() and not (t.body -> 'tried' ? o.agent)
             union all
             select t.id, a.agent, 1.0 from tasks t cross join unnest(",
    );
    b.push_bind(names.clone()).push(
        "::text[]) a(agent)
             where t.state = 'ready' and t.assignee = 'agent:open'
               and not (t.body -> 'tried' ? a.agent)
               and (select s.dispatch from channel_settings s
                    where s.dispatch is not null
                      and (s.channel = t.channel or starts_with(t.channel, s.channel || '/'))
                    order by length(s.channel) desc limit 1) is not distinct from 'queue'
             union all
             select t.id, a.agent, 0.0 from tasks t cross join unnest(",
    );
    b.push_bind(names).push(
        "::text[]) a(agent)
             where t.state = 'ready' and t.assignee = 'agent:open'
               and t.updated_at <= now() - make_interval(secs => ",
    );
    b.push_bind(degraded).push(
        ") and not exists (select from route_revisions r where r.task = t.id and r.revision = t.revision)
         ) c join tasks t on t.id = c.id where true",
    );
    if let Some(id) = req.id {
        b.push(" and t.id = ").push_bind(id.uuid());
    }
    if let Some(u) = &req.under {
        b.push(" and (t.channel = ")
            .push_bind(u.as_str())
            .push(" or (t.channel > ")
            .push_bind(format!("{u}/"))
            .push(" and t.channel < ")
            .push_bind(format!("{u}0"))
            .push("))");
    }
    for (k, v) in &req.labels {
        b.push(" and exists (select from message_labels l where l.message = t.id and l.key = ")
            .push_bind(k.clone())
            .push(" and l.value = ")
            .push_bind(v.clone())
            .push(")");
    }
    b.push(" order by c.score desc, t.created_at, t.id limit ")
        .push_bind(CANDIDATES);
    let mut conn = ctx.conn().await?;
    let rows = b.build().fetch_all(&mut *conn).await?;
    rows.iter()
        .map(|r| {
            Ok(Candidate {
                id: Id::from_uuid(IdKind::Message, r.get("id")).map_err(store::stored)?,
                channel: r
                    .get::<String, _>("channel")
                    .parse()
                    .map_err(store::stored)?,
                agent: r
                    .get::<String, _>("assignee")
                    .parse()
                    .map_err(store::stored)?,
            })
        })
        .collect()
}

/// One pass: the first candidate this caller wins, or `None`.
async fn try_claim(
    ctx: &Ctx,
    shared: &Shared,
    caller: &Caller,
    agents: &[Principal],
    req: &ClaimRequest,
) -> Result<Option<ClaimResponse>> {
    let mut agents = agents.to_vec();
    let said = core::ran(req.harness.clone(), req.model.clone()).map_err(store::refused)?;
    // Each page is either won, lost to claims that others made, or drops
    // an agent at its limit, so this ends.
    loop {
        let found = candidates(ctx, &agents, req).await?;
        let full = found.len() == CANDIDATES as usize;
        for c in found {
            if !agents.contains(&c.agent) {
                continue;
            }
            let gate = shared.gate(&c.agent);
            let _held = gate.lock().await;
            // Whoever held the gate may have just taken it: a plain read
            // is cheaper than a transaction that waits for locks to learn that.
            if !still_ready(ctx, &c).await? {
                continue;
            }
            match claim_one(ctx, shared, caller, &c, said.clone()).await {
                Ok(Some(r)) => return Ok(Some(r)),
                Ok(None) => {}
                Err(e) if e.code() == ErrorCode::Busy => agents.retain(|a| *a != c.agent),
                Err(e) => return Err(e),
            }
        }
        // A claim does not wake waiters, so while a full page may hide
        // more, read on rather than wait.
        if !full || agents.is_empty() {
            return Ok(None);
        }
    }
}

async fn still_ready(ctx: &Ctx, c: &Candidate) -> Result<bool> {
    let mut conn = ctx.conn().await?;
    Ok(sqlx::query_scalar(
        "select exists (select from tasks where id = $1 and state = 'ready'
                            and assignee in ($2, 'agent:open'))",
    )
    .bind(c.id.uuid())
    .bind(c.agent.to_string())
    .fetch_one(&mut *conn)
    .await?)
}

/// What a runner is about to start: it follows the agent's recipe. Anyone
/// else runs by its own means, whatever the declaration says.
fn declared(caller: &Caller, agent: Option<&Agent>) -> Option<Ran> {
    let run = agent?.run.as_ref()?;
    (caller.principal.kind() == PrincipalKind::Runner).then(|| Ran {
        harness: Some(run.harness.clone().unwrap_or_else(|| "command".into())),
        model: run.model.clone(),
        reported: false,
    })
}

/// Claims `c` in its own transaction; `None` if it is no longer ready
/// for this agent. `busy` when the agent is at its limit.
async fn claim_one(
    ctx: &Ctx,
    shared: &Shared,
    caller: &Caller,
    c: &Candidate,
    said: Option<Ran>,
) -> Result<Option<ClaimResponse>> {
    let mut tx = ctx.begin_for([&c.agent], [&c.channel]).await?;
    let Some(before) = store::load(&mut tx, c.id).await? else {
        return Ok(None);
    };
    let via = match caller.principal.kind() {
        PrincipalKind::Runner => Some(caller.principal.clone()),
        _ => caller.via.clone(),
    };
    let by = core::Actor {
        principal: c.agent.clone(),
        via: via.clone(),
        attempt: None,
        manages: false,
    };
    let agent = directory::get(&mut tx, &c.agent).await?;
    let ran = said.or_else(|| declared(caller, agent.as_ref()));
    let lease = shared.settings.lease_secs;
    let mut rc = store::rule_ctx(&mut tx, &before, Some(by), lease, None).await?;
    if before.assignee.is_open() {
        // The claimer's limits, and whether the board lets it take it now.
        let name = c.agent.to_string();
        let live = store::live_claims(&mut tx, std::slice::from_ref(&name)).await?;
        rc.agent = Some(core::AgentCtx {
            limits: directory::limits(&mut tx, &c.agent).await?,
            live_claims: live.get(&name).copied().unwrap_or(0),
        });
        rc.offered = crate::route::claimable(&mut tx, &before, &c.agent).await?;
    }
    let tr = match core::apply(&before, Command::Claim { ran }, &rc) {
        Ok(tr) => tr,
        Err(r) if r.code == ErrorCode::Busy => return Err(store::refused(r)),
        Err(_) => return Ok(None),
    };
    let t = tr.task;
    store::save(&mut tx, &t).await?;
    let actor = stafet_kernel::Actor {
        principal: c.agent.clone(),
        via: via.clone(),
    };
    store::append(&mut tx, &actor, &t, &tr.events).await?;
    let attempt = Attempt {
        task: t.id,
        epoch: t.epoch,
    };
    let ttl = if c.agent.is_agent() {
        lease + TOKEN_GRACE
    } else {
        PERSON_TOKEN_SECS
    };
    let mut mint = Mint::new(TokenKind::Attempt, &c.agent, ttl);
    mint.via = via.as_ref();
    mint.attempt = Some(&attempt);
    mint.created_by = Some(&caller.principal);
    let minted = tokens::mint(&mut tx, mint).await?;
    tx.commit().await?;
    Ok(Some(ClaimResponse {
        task: Some(t),
        token: Some(minted.token),
        agent,
    }))
}
