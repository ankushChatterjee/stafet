//! The gate: who the board lets take a task or read a post. The policies
//! say who may take it ([`crate::policies::gate`]); the agent must also be
//! able to read where it is, and not have tried it. The ranker scores only
//! these agents, and the board asks again on every claim and every feed
//! read, so a ranker can never widen it.

use std::collections::{BTreeSet, HashMap};

use axum::{Json, extract::State};
use sqlx::{PgConnection, Row};
use stafet_kernel::{Caller, Ctx, Error, Path, Policy, Result};
use stafet_policy::PrincipalScope;
use stafet_proto::{
    Agent, ChannelPath, Id, IdKind, Message, Principal, Resource, Task, TaskState, Verb,
    api::route::{Candidate, Held, PostRoute, TaskRoute},
};

use super::require_ranker;
use crate::{
    directory, log,
    policies::{
        self,
        gate::{Ask, Gate},
    },
    tasks,
};

/// Characters of a held task's text the scorer reads.
const HELD_CHARS: usize = 600;
/// Characters of an agent's `about`.
const ABOUT_CHARS: usize = 400;

fn hidden(id: Id) -> Error {
    Error::not_found(format!("no message {id}"))
}

/// Who may read one channel: an agent reads what its owner does. Each
/// owner's rights are loaded once.
struct Readers<'a> {
    channel: &'a ChannelPath,
    owners: HashMap<Principal, bool>,
}

impl<'a> Readers<'a> {
    fn of(channel: &'a ChannelPath) -> Self {
        Self {
            channel,
            owners: HashMap::new(),
        }
    }

    async fn has(&mut self, conn: &mut PgConnection, owner: Option<&Principal>) -> Result<bool> {
        let Some(owner) = owner else { return Ok(false) };
        if let Some(r) = self.owners.get(owner) {
            return Ok(*r);
        }
        let r = Policy::load_own(conn, owner)
            .await?
            .can(Verb::Read, &Resource::Channel(self.channel.clone()))
            .allowed;
        self.owners.insert(owner.clone(), r);
        Ok(r)
    }
}

/// Whether an agent of `owner` may read `channel`.
pub(super) async fn reads(
    conn: &mut PgConnection,
    owner: Option<&Principal>,
    channel: &ChannelPath,
) -> Result<bool> {
    Readers::of(channel).has(conn, owner).await
}

/// Why each of `agents` may not take `t`, in their order; `None` for one
/// that may. Two queries for the decisions, and one per owner of those the
/// policies let take it.
pub async fn weigh(
    conn: &mut PgConnection,
    t: &Task,
    agents: &[Principal],
) -> Result<Vec<(Principal, Option<String>)>> {
    let ask = Ask::task(t);
    let gate = Gate::load(conn, agents, &[ask]).await?;
    let mut readers = Readers::of(&t.channel);
    let mut out = Vec::with_capacity(agents.len());
    for a in agents {
        let d = gate.ask(a, &ask)?;
        let why = if !a.is_named_agent() || (t.assignee.is_named_agent() && t.assignee != *a) {
            Some("the task is for someone else".to_owned())
        } else if t.tried.contains(a) {
            Some("already tried or passed it".to_owned())
        } else if !d.allowed() {
            Some(d.reason())
        } else if !readers.has(conn, gate.owner(a)).await? {
            Some(format!("its owner may not read #{}", t.channel))
        } else {
            None
        };
        out.push((a.clone(), why));
    }
    Ok(out)
}

/// The agents some policy might let take `t`: those the permits in scope
/// name, as agents, by their owner or by their owner's team; and the
/// author's own, when it also started the task (the default). For a task
/// that names an agent, that one. Two queries. Each is still to be asked.
async fn found(conn: &mut PgConnection, t: &Task) -> Result<Vec<Principal>> {
    if t.assignee.is_named_agent() {
        return Ok(vec![t.assignee.clone()]);
    }
    let (mut agents, mut owners, mut teams) = (vec![], vec![], vec![]);
    for scope in policies::agents_permitted_under(conn, &t.channel).await? {
        match scope {
            PrincipalScope::Agent(a) => agents.push(a.to_string()),
            PrincipalScope::Account(a) => owners.push(a.to_string()),
            PrincipalScope::Team(a) => teams.push(a.to_string()),
            PrincipalScope::Any => {}
        }
    }
    if t.origin.as_ref() == Some(&t.owner) {
        owners.push(t.owner.to_string());
    }
    let names: Vec<String> = sqlx::query_scalar(
        "select name from agents
         where name = any($1) or owner = any($2)
            or owner in (select member from team_members where 'team:' || team = any($3))
         order by name",
    )
    .bind(&agents)
    .bind(&owners)
    .bind(&teams)
    .fetch_all(conn)
    .await?;
    names
        .iter()
        .map(|n| {
            n.parse()
                .map_err(|e: stafet_proto::Invalid| Error::internal(format!("stored agent: {e}")))
        })
        .collect()
}

/// Reasons shown for a task no agent may take.
const REASONS: usize = 5;

/// Why no agent may take `t`: what the policies said of each they might
/// have let take it, or, when there was none, what was considered.
pub async fn why_nobody(conn: &mut PgConnection, t: &Task) -> Result<String> {
    let agents = found(conn, t).await?;
    if agents.is_empty() {
        let d = policies::gate::nobody(conn, &t.channel).await?;
        return Ok(format!("no agent may take it: {}", d.reason()));
    }
    let weighed = weigh(conn, t, &agents).await?;
    let may: Vec<String> = weighed
        .iter()
        .filter(|(_, why)| why.is_none())
        .map(|(a, _)| a.to_string())
        .collect();
    if may.is_empty() {
        return Ok(refusals(&weighed));
    }
    Ok(format!(
        "the order named none of those that may take it: {}",
        may.join(", ")
    ))
}

/// What [`weigh`] refused, as one line.
pub(super) fn refusals(weighed: &[(Principal, Option<String>)]) -> String {
    let mut why: Vec<String> = weighed
        .iter()
        .filter_map(|(a, w)| Some(format!("{a}: {}", w.as_ref()?)))
        .collect();
    let more = why.len().saturating_sub(REASONS);
    why.truncate(REASONS);
    if more > 0 {
        why.push(format!("and {more} more"));
    }
    format!("no agent may take it: {}", why.join("; "))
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
    let names = found(conn, t).await?;
    let names: Vec<String> = weigh(conn, t, &names)
        .await?
        .into_iter()
        .filter(|(_, why)| why.is_none())
        .map(|(a, _)| a.to_string())
        .collect();
    let mut out = Vec::new();
    // An agent none of whose live sessions can get the channel's secrets is
    // not available for the task, though the claim checks it again.
    let needs = crate::resources::secrets(conn, &t.channel).await?;
    let fillers = if needs.is_empty() {
        None
    } else {
        let wanted: Vec<&str> = needs.keys().map(String::as_str).collect();
        Some(crate::sessions::fillers(conn, &names, &wanted).await?)
    };
    for a in directory::some(conn, &names).await? {
        let name = a.name.to_string();
        let mut c = candidate(conn, a, true).await?;
        if fillers.as_ref().is_some_and(|f| !f.contains(&name)) {
            c.online = false;
        }
        out.push(c);
    }
    Ok(out)
}

/// Every agent that may read `m`'s channel, but not its author.
async fn post_candidates(conn: &mut PgConnection, m: &Message) -> Result<Vec<Candidate>> {
    let mut all = directory::list(conn).await?;
    all.retain(|a| a.name != m.author && a.name.is_named_agent());
    let ask = Ask::message(m.id, &m.channel, &m.author);
    let gate = Gate::load(conn, all.iter().map(|a| &a.name), &[ask]).await?;
    let mut readers = Readers::of(&m.channel);
    let mut out = Vec::new();
    for a in all {
        if readers.has(conn, gate.owner(&a.name)).await? {
            let trusts = gate.trusted(&a.name, &ask)? == Some(true);
            out.push(candidate(conn, a, trusts).await?);
        }
    }
    Ok(out)
}

/// Agents in a reply's thread: who holds or owns its task, and who
/// posted in it, but not an agent that passed the task: it said the work
/// is not its own. The author is left out, unless it wrote from another
/// task and this one is held by a second session of the same agent.
async fn thread_agents(conn: &mut PgConnection, m: &Message) -> Result<Vec<Principal>> {
    if m.thread == m.id {
        return Ok(vec![]);
    }
    let mut set = BTreeSet::new();
    let mut passed = Vec::new();
    let mut twin = None;
    if let Some(t) = tasks::load(conn, m.thread).await? {
        passed = t.tried.clone();
        if let Some(h) = t.holder.filter(|_| t.state == TaskState::Claimed) {
            if h.agent == m.author && !m.from_this_thread() {
                twin = Some(h.agent.clone());
            }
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
    set.extend(twin);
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
