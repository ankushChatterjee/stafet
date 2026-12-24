//! `POST /tasks/claim`: the best ready task for any of the agents given:
//! a task named for one of them, or an open task with an offer to one of
//! them that is visible now, highest score first, then oldest.
//!
//! Candidates are picked without locks. Each
//! is then tried in a transaction holding the agent's lock and the
//! channel's, where the rule checks it again and the concurrency limit;
//! on a loss the next one is tried. Through a session, a claim also skips
//! the channels whose work it cannot fill for an agent: it must hold, or
//! fetch, every secret the channel shares and every name in the agent's
//! `run.secrets` (`docs/04_tasks.md`). With `wait`, the request sleeps on the
//! waker, holding no connection, until a task event could change the answer.

use std::{sync::Arc, time::Duration};

use axum::{Extension, Json, extract::State};
use sqlx::{Postgres, QueryBuilder, Row};
use stafet_core::{self as core, Command};
use stafet_kernel::{Attempt, Caller, Ctx, Error, Result};
use stafet_proto::{
    Agent, AgentPattern, ChannelPath, ErrorCode, EventKind, Id, IdKind, MAX_WAIT_SECS, Principal,
    PrincipalKind, Ran,
    api::tasks::{ClaimRequest, ClaimResponse, ClaimedChannel},
    credentials::missing,
    resources::has_secret,
};

use super::{Shared, actions::TOKEN_GRACE, store};
use crate::{
    access::tokens::{self, Mint, TokenKind},
    directory,
    policies::gate::{self, Ask},
    resources, sessions,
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
    let who = allowed(&ctx, &caller, &req).await?;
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
                // task readied, or a slot freed under the agent's limit. So can a policy, whatever
                // channel it is about, an agent registered or declared anew, and what
                // a channel shares.
                w.touched.iter().any(|t| {
                    matches!(
                        t.kind,
                        EventKind::PolicyWritten
                            | EventKind::PolicyRetired
                            | EventKind::AgentApplied
                            | EventKind::ChannelResourcesSet
                    ) || t.kind.is_task()
                        && !matches!(t.kind, EventKind::TaskClaimed | EventKind::TaskRunning)
                        && under.as_ref().is_none_or(|u| u.covers(&t.channel))
                })
            },
            || async {
                if who.patterns.is_empty() {
                    return try_claim(&ctx, &shared, &caller, &who, &req).await;
                }
                // Its account may have registered another since the last look.
                let owned = directory::owned_by(&mut *ctx.conn().await?, &caller.principal).await?;
                let agents = sessions::select(&who.named, &who.patterns, owned);
                let who = Claimer {
                    agents,
                    ..who.clone()
                };
                try_claim(&ctx, &shared, &caller, &who, &req).await
            },
        )
        .await?;
    Ok(Json(found.unwrap_or(ClaimResponse {
        task: None,
        token: None,
        agent: None,
        channel: None,
        words: None,
    })))
}

/// Who a claim is for, and through what.
#[derive(Clone)]
struct Claimer {
    agents: Vec<Principal>,
    /// The session's patterns, if the claim is for all it runs: `agents`
    /// then changes as its account registers and removes agents.
    patterns: Vec<AgentPattern>,
    /// Those of `agents` that hold whatever the patterns match.
    named: Vec<Principal>,
    /// The runner session claiming, which every agent's owner is the
    /// account of.
    session: Option<Id>,
    /// The credential names the session stated, per agent: what it can fill.
    held: sessions::Stated,
    /// The session can also fetch from the credential store.
    fetches: bool,
}

/// What one try at a candidate came to.
enum Outcome {
    Won(Box<ClaimResponse>),
    /// Not this agent's to take, or no longer ready: it is passed over for
    /// this agent.
    Gone,
    /// The session cannot fill what this agent's work in the channel takes:
    /// the channel is passed over for it, and the task stays ready for
    /// others.
    Unfilled,
}

/// Who the claim is for: the caller itself, or, through a live session of
/// its account, the agents of the session that the account owns.
async fn allowed(ctx: &Ctx, caller: &Caller, req: &ClaimRequest) -> Result<Claimer> {
    if req.agents.len() > MAX_AGENTS {
        return Err(Error::invalid(format!(
            "a claim names at most {MAX_AGENTS} agents"
        )));
    }
    let Some(sid) = req.session else {
        return match &req.agents[..] {
            [] if matches!(
                caller.principal.kind(),
                PrincipalKind::Agent | PrincipalKind::User
            ) =>
            {
                Ok(Claimer {
                    agents: vec![caller.principal.clone()],
                    patterns: vec![],
                    named: vec![],
                    session: None,
                    held: sessions::Stated::default(),
                    fetches: false,
                })
            }
            [] => Err(Error::invalid("name the agents to claim for")),
            named => match named.iter().find(|a| **a != caller.principal) {
                None => Ok(Claimer {
                    agents: named.to_vec(),
                    patterns: vec![],
                    named: vec![],
                    session: None,
                    held: sessions::Stated::default(),
                    fetches: false,
                }),
                Some(a) => Err(Error::forbidden(format!(
                    "{} may not claim for {a}",
                    caller.principal
                ))
                .with_hint("claim for other agents through a session of their owner's account")),
            },
        };
    };
    if !caller.principal.is_account() {
        return Err(Error::forbidden(
            "only a person or a service account has a session",
        ));
    }
    let mut conn = ctx.conn().await?;
    let seen = sessions::see(&mut conn, sid, &caller.principal)
        .await?
        .ok_or_else(|| sessions::ended(sid))?;
    let agents = if req.agents.is_empty() {
        seen.agents.clone()
    } else {
        req.agents.clone()
    };
    if let Some(a) = agents.iter().find(|a| !seen.agents.contains(a)) {
        return Err(Error::forbidden(format!(
            "{a} is not one of the session's agents"
        )));
    }
    let owners = directory::owners(&mut conn, &agents).await?;
    for a in &agents {
        if !owners
            .get(a)
            .is_some_and(|o| core::may_claim(&seen.account, o))
        {
            return Err(
                Error::forbidden(format!("{} may not claim for {a}", seen.account))
                    .with_hint("a session claims for agents its account owns"),
            );
        }
    }
    Ok(Claimer {
        patterns: if req.agents.is_empty() {
            seen.patterns
        } else {
            vec![]
        },
        named: seen.named,
        agents,
        session: Some(sid),
        held: seen.credentials,
        fetches: seen.fetches,
    })
}

/// What one claim has already found it cannot take, left out of its next
/// reads: a page full of these would otherwise be read for ever.
#[derive(Default)]
struct Skip {
    /// A channel, for one agent.
    channels: Vec<(String, String)>,
    /// A task, for one agent.
    pairs: Vec<(uuid::Uuid, String)>,
}

struct Candidate {
    id: Id,
    channel: ChannelPath,
    agent: Principal,
}

/// Ready tasks for `agents`, best first, read without locks: those named
/// for them, open tasks with a visible offer to them, and open tasks the
/// ranker has left without offers too long (any of them may try; the
/// claim checks the gate).
async fn candidates(
    ctx: &Ctx,
    agents: &[Principal],
    req: &ClaimRequest,
    skip: &Skip,
) -> Result<Vec<Candidate>> {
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
    if !skip.channels.is_empty() {
        let (channels, agents): (Vec<String>, Vec<String>) = skip.channels.iter().cloned().unzip();
        b.push(" and not exists (select from unnest(")
            .push_bind(channels)
            .push("::text[], ")
            .push_bind(agents)
            .push("::text[]) s(channel, agent) where s.channel = t.channel and s.agent = c.agent)");
    }
    if !skip.pairs.is_empty() {
        let (tasks, agents): (Vec<uuid::Uuid>, Vec<String>) = skip.pairs.iter().cloned().unzip();
        b.push(" and not exists (select from unnest(")
            .push_bind(tasks)
            .push("::uuid[], ")
            .push_bind(agents)
            .push("::text[]) s(task, agent) where s.task = t.id and s.agent = c.agent)");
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
    who: &Claimer,
    req: &ClaimRequest,
) -> Result<Option<ClaimResponse>> {
    let mut agents = who.agents.clone();
    let mut skip = Skip::default();
    let said = core::ran(req.harness.clone(), req.model.clone()).map_err(store::refused)?;
    // Each page is either won, lost to claims that others made, skipped from
    // now on, or drops an agent at its limit, so this ends.
    loop {
        let found = candidates(ctx, &agents, req, &skip).await?;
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
            match claim_one(ctx, shared, caller, who, &c, said.clone()).await {
                Ok(Outcome::Won(r)) => return Ok(Some(*r)),
                Ok(Outcome::Gone) => skip.pairs.push((c.id.uuid(), c.agent.to_string())),
                Ok(Outcome::Unfilled) => skip
                    .channels
                    .push((c.channel.to_string(), c.agent.to_string())),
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
fn declared(session: Option<Id>, agent: Option<&Agent>) -> Option<Ran> {
    let run = agent?.run.as_ref()?;
    session.map(|_| Ran {
        harness: Some(run.harness.clone().unwrap_or_else(|| "command".into())),
        model: run.model.clone(),
        reported: false,
    })
}

/// Claims `c` in its own transaction; `Gone` if it is no longer ready
/// for this agent. `busy` when the agent is at its limit.
async fn claim_one(
    ctx: &Ctx,
    shared: &Shared,
    caller: &Caller,
    who: &Claimer,
    c: &Candidate,
    said: Option<Ran>,
) -> Result<Outcome> {
    let session = who.session;
    let mut tx = ctx.begin_for([&c.agent], [&c.channel]).await?;
    let Some(before) = store::load(&mut tx, c.id).await? else {
        return Ok(Outcome::Gone);
    };
    let via = session.or(caller.via);
    let agent = directory::get(&mut tx, &c.agent).await?;
    // The account the claim is for: the session's, else the agent's owner,
    // else (a person claiming for themself) the person.
    let account = match (&session, &agent) {
        (Some(_), _) => Some(caller.principal.clone()),
        (None, Some(a)) => Some(a.owner.clone()),
        (None, None) => c.agent.is_user().then(|| c.agent.clone()),
    };
    let by = core::Actor {
        principal: c.agent.clone(),
        account: account.clone(),
        via,
        attempt: None,
        manages: false,
    };
    let shared_here = resources::all(&mut tx, &c.channel).await?.resources;
    if session.is_some() {
        let secrets = shared_here.iter().filter(|(_, o)| has_secret(o));
        let secrets: Vec<&str> = secrets.map(|(n, _)| n.as_str()).collect();
        let mut stated = who.held.of(&c.agent);
        if who.fetches {
            stated.extend(secrets.iter().map(|n| (*n).to_owned()));
        }
        let run = agent.as_ref().and_then(|a| a.run.as_ref());
        let declared = run.iter().flat_map(|r| &r.secrets).map(String::as_str);
        if !missing(declared.chain(secrets), &stated).is_empty() {
            return Ok(Outcome::Unfilled);
        }
    }
    let ran = said.or_else(|| declared(session, agent.as_ref()));
    let lease = shared.settings.lease_secs;
    // The agent's cap, claims, capacity and version, read once under its
    // lock: the claim is held to them, and records the version.
    let known = agent.as_ref().map(directory::rule_ctx).unwrap_or_default();
    let mut rc = store::rule_ctx(&mut tx, &before, Some(by), lease, None, Some(known)).await?;
    // Every claim by an agent is asked, one that names it included: what it
    // may take can have changed since the task was made.
    let mut words = None;
    if c.agent.is_agent() {
        let d = gate::may_take(&mut tx, &c.agent, &Ask::task(&before)).await?;
        rc.refused = (!d.allowed()).then(|| d.reason());
        words = Some(gate::words(&d));
    }
    if before.assignee.is_open()
        && rc.refused.is_none()
        && let Some(a) = &agent
    {
        rc.offered = crate::route::claimable(&mut tx, &before, &c.agent, &a.owner).await?;
    }
    let tr = match core::apply(&before, Command::Claim { ran }, &rc) {
        Ok(tr) => tr,
        Err(r) if r.code == ErrorCode::Busy => return Err(store::refused(r)),
        Err(_) => return Ok(Outcome::Gone),
    };
    let t = tr.task;
    let channel = ClaimedChannel {
        description: rc.channel.description.clone(),
        resources: shared_here,
    };
    store::save(&mut tx, &t).await?;
    let actor = stafet_kernel::Actor {
        principal: c.agent.clone(),
        via,
        account: account.clone(),
        attempt: None,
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
    mint.via = via;
    mint.attempt = Some(&attempt);
    mint.created_by = Some(&caller.principal);
    let minted = tokens::mint(&mut tx, mint).await?;
    tx.commit().await?;
    Ok(Outcome::Won(Box::new(ClaimResponse {
        task: Some(t),
        token: Some(minted.token),
        agent,
        channel: Some(channel),
        words,
    })))
}
