//! The gate: who the board lets take a task or read a post. The ranker
//! scores only these agents, and the board checks the same rule again on
//! every claim and every feed read, so a ranker can never widen it.

use std::collections::BTreeSet;

use axum::{Json, extract::State};
use sqlx::{PgConnection, Row};
use stafet_kernel::{Caller, Ctx, Error, Path, Policy, Result};
use stafet_proto::{
    Agent, Id, IdKind, Message, Principal, Resource, Task, TaskState, Verb,
    api::route::{Candidate, Held, PostRoute, TaskRoute},
};

use super::require_ranker;
use crate::{directory, log, tasks};

/// Characters of a held task's text the scorer reads.
const HELD_CHARS: usize = 600;
/// Characters of an agent's `about`.
const ABOUT_CHARS: usize = 400;

fn hidden(id: Id) -> Error {
    Error::not_found(format!("no message {id}"))
}

/// Whether `agent` may read `channel`, by its own grants.
async fn reads(
    conn: &mut PgConnection,
    agent: &Principal,
    t: &stafet_proto::ChannelPath,
) -> Result<bool> {
    let p = crate::access::accounts::acting(conn, agent).await?;
    Ok(p.can(Verb::Read, &Resource::Channel(t.clone())).allowed)
}

/// The gate for one agent and one task, in the caller's transaction.
pub async fn allows(conn: &mut PgConnection, t: &Task, agent: &Principal) -> Result<bool> {
    if !agent.is_named_agent() || t.tried.contains(agent) {
        return Ok(false);
    }
    if t.assignee.is_named_agent() && t.assignee != *agent {
        return Ok(false);
    }
    if directory::get(conn, agent).await?.is_none() {
        return Ok(false);
    }
    if !reads(conn, agent, &t.channel).await? {
        return Ok(false);
    }
    let author = Policy::load_own(conn, &t.owner).await?;
    Ok(author.can(Verb::Instruct, &Resource::agent(agent)?).allowed)
}

fn about(a: &Agent) -> String {
    let mut s = a.card.description.trim().to_owned();
    for k in &a.card.skills {
        if !k.description.trim().is_empty() {
            s.push(' ');
            s.push_str(k.description.trim());
        }
    }
    cut(&s, ABOUT_CHARS)
}

fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// What `agent` holds now, for its profile.
async fn holds(conn: &mut PgConnection, agent: &Principal) -> Result<Vec<Held>> {
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "select id from tasks where holder = $1 and state = 'claimed' order by updated_at limit 3",
    )
    .bind(agent.to_string())
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::new();
    for u in ids {
        let id = Id::from_uuid(IdKind::Message, u).map_err(|e| Error::internal(e.to_string()))?;
        let (Some(t), Some(m)) = (tasks::load(conn, id).await?, log::message(conn, id).await?)
        else {
            continue;
        };
        // Made by an agent at work on a task: this one is part of that.
        let part_of: Option<String> = if t.owner.is_agent() {
            sqlx::query_scalar(
                "select body->>'title' from tasks where holder = $1 and state = 'claimed' \
                 and id <> $2 order by updated_at limit 1",
            )
            .bind(t.owner.to_string())
            .bind(u)
            .fetch_optional(&mut *conn)
            .await?
        } else {
            None
        };
        out.push(Held {
            task: id,
            channel: t.channel,
            title: t.title,
            text: cut(&m.text, HELD_CHARS),
            labels: m.labels,
            part_of,
            owner: Some(t.owner.clone()),
        });
    }
    Ok(out)
}

async fn candidate(conn: &mut PgConnection, a: Agent, trusts: bool) -> Result<Candidate> {
    let holds = holds(conn, &a.name).await?;
    Ok(Candidate {
        trusts,
        about: about(&a),
        busy: stafet_core::capacity::is_busy(a.claimed, a.capacity, a.limits.concurrent),
        capacity: a.capacity,
        online: a.online,
        wants: a.wants,
        holds,
        agent: a.name,
    })
}

/// Every agent that may claim `t` now. Empty unless it is ready or waiting.
pub async fn task_candidates(conn: &mut PgConnection, t: &Task) -> Result<Vec<Candidate>> {
    if !matches!(t.state, TaskState::Ready | TaskState::Waiting) {
        return Ok(vec![]);
    }
    let author = Policy::load_own(conn, &t.owner).await?;
    let mut out = Vec::new();
    let all = directory::list(conn).await?;
    // An agent none of whose live sessions can fill the channel's needs is
    // not available for the task, though the claim checks it again.
    let needs = log::settings(conn, &t.channel).await?.needs;
    let fillers = if needs.is_empty() {
        None
    } else {
        let names: Vec<String> = all.iter().map(|a| a.name.to_string()).collect();
        let wanted: Vec<&str> = needs.iter().map(|n| n.name.as_str()).collect();
        Some(crate::sessions::fillers(conn, &names, &wanted).await?)
    };
    for a in all {
        let name = a.name.clone();
        if !name.is_named_agent() || t.tried.contains(&name) {
            continue;
        }
        if t.assignee.is_named_agent() && t.assignee != name {
            continue;
        }
        if !author.can(Verb::Instruct, &Resource::agent(&name)?).allowed {
            continue;
        }
        if !reads(conn, &name, &t.channel).await? {
            continue;
        }
        let mut c = candidate(conn, a, true).await?;
        if fillers
            .as_ref()
            .is_some_and(|f| !f.contains(&name.to_string()))
        {
            c.online = false;
        }
        out.push(c);
    }
    Ok(out)
}

/// Every agent that may read `m`'s channel, but not its author.
async fn post_candidates(conn: &mut PgConnection, m: &Message) -> Result<Vec<Candidate>> {
    let author = Policy::load_own(conn, &m.author).await?;
    let mut out = Vec::new();
    for a in directory::list(conn).await? {
        if a.name == m.author || !a.name.is_named_agent() {
            continue;
        }
        if reads(conn, &a.name, &m.channel).await? {
            let trusts = author
                .can(Verb::Instruct, &Resource::agent(&a.name)?)
                .allowed;
            let c = candidate(conn, a, trusts).await?;
            out.push(c);
        }
    }
    Ok(out)
}

/// Agents in a reply's thread: who holds or owns its task, and who
/// posted in it, but not an agent that passed the task: it said the work
/// is not its own.
async fn thread_agents(conn: &mut PgConnection, m: &Message) -> Result<Vec<Principal>> {
    if m.thread == m.id {
        return Ok(vec![]);
    }
    let mut set = BTreeSet::new();
    let mut passed = Vec::new();
    if let Some(t) = tasks::load(conn, m.thread).await? {
        passed = t.tried.clone();
        if let Some(h) = t.holder.filter(|_| t.state == TaskState::Claimed) {
            set.insert(h.agent);
        }
        if t.owner.is_named_agent() {
            set.insert(t.owner);
        }
    }
    let rows = sqlx::query(
        "select distinct author from messages where thread = $1 and author like 'agent:%'",
    )
    .bind(m.thread.uuid())
    .fetch_all(&mut *conn)
    .await?;
    for r in rows {
        if let Ok(p) = r.get::<String, _>("author").parse::<Principal>() {
            set.insert(p);
        }
    }
    set.remove(&m.author);
    for p in &passed {
        set.remove(p);
    }
    Ok(set.into_iter().filter(Principal::is_named_agent).collect())
}

pub(super) async fn task_route(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<TaskRoute>> {
    require_ranker(&caller)?;
    let id = Id::parse_as(IdKind::Message, &id)?;
    let mut conn = ctx.conn().await?;
    let t = tasks::load(&mut conn, id)
        .await?
        .ok_or_else(|| hidden(id))?;
    let m = log::message(&mut conn, id)
        .await?
        .ok_or_else(|| hidden(id))?;
    let offered: bool = sqlx::query_scalar(
        "select exists (select from route_revisions where task = $1 and revision = $2)",
    )
    .bind(id.uuid())
    .bind(i64::try_from(t.revision).unwrap_or(i64::MAX))
    .fetch_one(&mut *conn)
    .await?;
    let candidates = task_candidates(&mut conn, &t).await?;
    Ok(Json(TaskRoute {
        text: m.text,
        labels: m.labels,
        offered,
        candidates,
        task: t,
    }))
}

pub(super) async fn post_route(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<PostRoute>> {
    require_ranker(&caller)?;
    let id = Id::parse_as(IdKind::Message, &id)?;
    let mut conn = ctx.conn().await?;
    let mut message = log::message(&mut conn, id)
        .await?
        .ok_or_else(|| hidden(id))?;
    tasks::attach(&mut conn, std::slice::from_mut(&mut message)).await?;
    let candidates = if message.task.is_some() {
        vec![]
    } else {
        post_candidates(&mut conn, &message).await?
    };
    let thread_agents = thread_agents(&mut conn, &message).await?;
    Ok(Json(PostRoute {
        message,
        candidates,
        thread_agents,
    }))
}
