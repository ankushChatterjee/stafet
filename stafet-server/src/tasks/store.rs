//! The tasks' rows, and the functions other features call inside their
//! own transactions: hooks make a task with [`create`], secrets ask who
//! holds one with [`live_claim`], the log attaches tasks with [`attach`].

use std::collections::{BTreeMap, HashMap};

use sqlx::{PgConnection, Row};
use stafet_core::{self as core, AgentCtx, TaskEvent};
use stafet_kernel::{Actor, Error, NewEvent, Result, Tx};
use stafet_proto::{
    ChannelPath, Id, IdKind, Message, Principal, Task, TaskState, Timestamp, api::tasks::CreateTask,
};
use time::OffsetDateTime;

use crate::{directory, log};

/// Longest title made from a task's text when it has none.
const TITLE_CHARS: usize = 120;

/// A task's live claim, as the fence sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveClaim {
    pub agent: Principal,
    pub account: Option<Principal>,
    pub via: Option<Id>,
    pub epoch: u64,
    /// `None` for a person's claim.
    pub lease_until: Option<Timestamp>,
}

/// A rule's refusal as an answer. `busy` carries `Retry-After`.
pub(super) fn refused(r: core::Refusal) -> Error {
    match r.code {
        stafet_proto::ErrorCode::Busy => Error::busy(r.message, 1),
        _ => stafet_proto::ApiError::from(r).into(),
    }
}

pub(super) fn stored<E: std::fmt::Display>(e: E) -> Error {
    Error::internal(format!("stored task: {e}"))
}

/// A task by ID, whoever may read it.
pub async fn load(conn: &mut PgConnection, id: Id) -> Result<Option<Task>> {
    let body: Option<serde_json::Value> =
        sqlx::query_scalar("select body from tasks where id = $1")
            .bind(id.uuid())
            .fetch_optional(conn)
            .await?;
    Ok(body.map(serde_json::from_value).transpose()?)
}

/// The tasks among `ids`, whoever may read them; one query.
pub async fn load_all(conn: &mut PgConnection, ids: &[Id]) -> Result<HashMap<Id, Task>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let uuids: Vec<uuid::Uuid> = ids.iter().map(Id::uuid).collect();
    let bodies: Vec<serde_json::Value> =
        sqlx::query_scalar("select body from tasks where id = any($1)")
            .bind(&uuids)
            .fetch_all(conn)
            .await?;
    bodies
        .into_iter()
        .map(|b| {
            let t: Task = serde_json::from_value(b)?;
            Ok((t.id, t))
        })
        .collect()
}

/// The live claim on `task`, by the database's clock: what the attempt
/// check accepts.
pub async fn live_claim(conn: &mut PgConnection, task: Id) -> Result<Option<LiveClaim>> {
    let body: Option<serde_json::Value> = sqlx::query_scalar(
        "select body -> 'holder' from tasks where id = $1 and state = 'claimed'
           and (lease_until is null or lease_until > now())",
    )
    .bind(task.uuid())
    .fetch_optional(conn)
    .await?;
    let holder: Option<stafet_proto::Holder> = body.map(serde_json::from_value).transpose()?;
    Ok(holder.map(|h| LiveClaim {
        agent: h.agent,
        account: h.account,
        via: h.via,
        epoch: h.epoch,
        lease_until: h.lease_until,
    }))
}

/// How many live claims each of `agents` holds; absent means none.
pub async fn live_claims(
    conn: &mut PgConnection,
    agents: &[String],
) -> Result<HashMap<String, u32>> {
    let rows = sqlx::query(
        "select holder, count(*) as n from tasks
         where state = 'claimed' and holder = any($1)
           and (lease_until is null or lease_until > now())
         group by holder",
    )
    .bind(agents)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let n: i64 = r.get("n");
            (r.get("holder"), u32::try_from(n).unwrap_or(u32::MAX))
        })
        .collect())
}

/// Fills `task` on each root that is one.
pub async fn attach(conn: &mut PgConnection, msgs: &mut [Message]) -> Result<()> {
    let roots: Vec<Id> = msgs
        .iter()
        .filter(|m| m.id == m.thread)
        .map(|m| m.id)
        .collect();
    if roots.is_empty() {
        return Ok(());
    }
    let mut tasks = load_all(conn, &roots).await?;
    for m in msgs {
        m.task = tasks.remove(&m.id).map(Box::new);
    }
    Ok(())
}

/// The channels of `ids`, or 404 naming one that is not a task.
pub(super) async fn channels_of(
    conn: &mut PgConnection,
    ids: &[Id],
) -> Result<BTreeMap<Id, ChannelPath>> {
    let uuids: Vec<uuid::Uuid> = ids.iter().map(Id::uuid).collect();
    let rows = sqlx::query("select id, channel from tasks where id = any($1)")
        .bind(&uuids)
        .fetch_all(conn)
        .await?;
    let mut found = BTreeMap::new();
    for r in rows {
        let id = Id::from_uuid(IdKind::Message, r.get("id")).map_err(stored)?;
        found.insert(id, r.get::<String, _>("channel").parse().map_err(stored)?);
    }
    match ids.iter().find(|i| !found.contains_key(i)) {
        Some(missing) => Err(Error::not_found(format!("no task {missing}"))),
        None => Ok(found),
    }
}

/// Whether every one of `needs` is completed.
async fn all_completed(conn: &mut PgConnection, needs: &[Id]) -> Result<bool> {
    if needs.is_empty() {
        return Ok(true);
    }
    let uuids: Vec<uuid::Uuid> = needs.iter().map(Id::uuid).collect();
    let done: i64 =
        sqlx::query_scalar("select count(*) from tasks where id = any($1) and state = 'completed'")
            .bind(&uuids)
            .fetch_one(conn)
            .await?;
    Ok(usize::try_from(done).unwrap_or(0) == needs.len())
}

/// Now, by the database's clock, at this moment rather than when the
/// transaction began: a transaction may have waited for its locks.
pub(super) async fn now(conn: &mut PgConnection) -> Result<Timestamp> {
    let t: OffsetDateTime = sqlx::query_scalar("select clock_timestamp()")
        .fetch_one(conn)
        .await?;
    Ok(Timestamp::new(t))
}

/// What a rule needs about `task`, loaded in the caller's transaction.
/// `needs` replaces the task's own for [`core::Command::SetNeeds`].
/// `agent` is the claimer's in full, for [`core::Command::Claim`] and the
/// start clock ([`agent_for_start`]); left out, only the assignee's
/// limits are loaded.
pub(super) async fn rule_ctx(
    conn: &mut PgConnection,
    task: &Task,
    by: Option<core::Actor>,
    lease_secs: u64,
    needs: Option<&[Id]>,
    agent: Option<AgentCtx>,
) -> Result<core::Ctx> {
    let mut c = core::Ctx::new(now(conn).await?, by);
    c.lease_secs = lease_secs;
    c.channel = log::settings(conn, &task.channel).await?;
    c.agent = match agent {
        Some(a) => Some(a),
        // Every rule reads its attempt limit for the clock; only a claim
        // and the start clock read its claims and capacity, so only they
        // pay to load them.
        None if task.assignee.is_named_agent() => Some(AgentCtx {
            limits: directory::limits(conn, &task.assignee).await?,
            ..AgentCtx::default()
        }),
        None => None,
    };
    c.needs_done = all_completed(conn, needs.unwrap_or(&task.needs)).await?;
    Ok(c)
}

/// The agent a start clock waits on, when it is that clock and the task
/// names one.
pub(super) async fn agent_for_start(
    conn: &mut PgConnection,
    task: &Task,
    kind: stafet_proto::DueKind,
) -> Result<Option<AgentCtx>> {
    if kind == stafet_proto::DueKind::Start && task.assignee.is_named_agent() {
        return Ok(Some(directory::agent_ctx(conn, &task.assignee).await?));
    }
    Ok(None)
}

fn bigint(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Writes `t`'s row: the body and the columns copied from it.
pub(super) async fn save(conn: &mut PgConnection, t: &Task) -> Result<()> {
    let holder = t.holder.as_ref().filter(|_| t.state == TaskState::Claimed);
    sqlx::query(
        "update tasks set state = $2, owner = $3, assignee = $4, holder = $5, epoch = $6,
             lease_until = $7, due_at = $8, updated_at = $9, body = $10, revision = $11
         where id = $1",
    )
    .bind(t.id.uuid())
    .bind(t.state.as_str())
    .bind(t.owner.to_string())
    .bind(t.assignee.to_string())
    .bind(holder.map(|h| h.agent.to_string()))
    .bind(bigint(t.epoch))
    .bind(holder.and_then(|h| h.lease_until).map(Timestamp::get))
    .bind(t.due.map(|d| d.at.get()))
    .bind(t.updated_at.get())
    .bind(serde_json::to_value(t)?)
    .bind(bigint(t.revision))
    .execute(conn)
    .await?;
    Ok(())
}

/// Replaces `task`'s edges in the needs graph.
pub(super) async fn set_needs(conn: &mut PgConnection, task: Id, needs: &[Id]) -> Result<()> {
    let uuids: Vec<uuid::Uuid> = needs.iter().map(Id::uuid).collect();
    sqlx::query("delete from task_needs where task = $1 and need <> all($2)")
        .bind(task.uuid())
        .bind(&uuids)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "insert into task_needs (task, need) select $1, unnest($2::uuid[]) on conflict do nothing",
    )
    .bind(task.uuid())
    .bind(&uuids)
    .execute(conn)
    .await?;
    Ok(())
}

/// What every task reachable from `from` needs, for the cycle check.
pub(super) async fn needs_graph(
    conn: &mut PgConnection,
    from: &[Id],
) -> Result<HashMap<Id, Vec<Id>>> {
    let uuids: Vec<uuid::Uuid> = from.iter().map(Id::uuid).collect();
    let rows = sqlx::query(
        "with recursive r(id) as (
             select unnest($1::uuid[])
             union
             select n.need from task_needs n join r on n.task = r.id
         )
         select n.task, n.need from task_needs n join r on n.task = r.id",
    )
    .bind(&uuids)
    .fetch_all(conn)
    .await?;
    let mut g: HashMap<Id, Vec<Id>> = HashMap::new();
    for r in rows {
        let task = Id::from_uuid(IdKind::Message, r.get("task")).map_err(stored)?;
        let need = Id::from_uuid(IdKind::Message, r.get("need")).map_err(stored)?;
        g.entry(task).or_default().push(need);
    }
    Ok(g)
}

/// Appends a transition's events, by `actor`, in the task's channel.
pub(super) async fn append(
    tx: &mut Tx,
    actor: &Actor,
    t: &Task,
    events: &[TaskEvent],
) -> Result<()> {
    for e in events {
        tx.append(NewEvent {
            channel: &t.channel,
            kind: e.kind,
            subject: t.id.to_string(),
            actor,
            data: serde_json::to_value(&e.data)?,
        })
        .await?;
    }
    Ok(())
}

/// What a change to `before` does besides its row and events: a task
/// completed readies its dependents through the needs sweep, and a clock
/// set to now wakes the sweeps.
pub(super) async fn after(tx: &mut Tx, before: &Task, t: &Task, now: Timestamp) -> Result<()> {
    if t.state == TaskState::Completed && before.state != TaskState::Completed {
        // An update, not "do nothing", on a row another completion queued:
        // it holds the row until this commits, so the sweep cannot take it
        // and read this need as unfinished in between, and then drop it.
        let n = sqlx::query(
            "insert into task_needs_done (task)
             select n.task from task_needs n join tasks d on d.id = n.task
             where n.need = $1 and d.state = 'waiting'
             on conflict (task) do update set task = excluded.task",
        )
        .bind(t.id.uuid())
        .execute(&mut **tx)
        .await?
        .rows_affected();
        if n > 0 {
            tx.kick_sweeps();
        }
    }
    if t.due.is_some_and(|d| d.at <= now) {
        tx.kick_sweeps();
    }
    crate::route::after_task(tx, before, t).await
}

/// A title from the text's first line, when the poster gave none.
fn title_of(req: &CreateTask) -> String {
    match &req.title {
        Some(t) if !t.trim().is_empty() => t.trim().to_owned(),
        _ => {
            let line = req
                .text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            line.trim().chars().take(TITLE_CHARS).collect()
        }
    }
}

/// Posts a task's root and makes the task, by `by`, who becomes its owner.
/// Access is the caller's to check. `tx` holds the task's channel and the
/// channel of each of its needs, so a need cannot complete unseen between
/// the check and the commit.
pub async fn create(
    tx: &mut Tx,
    by: &Actor,
    origin: Option<Principal>,
    req: CreateTask,
) -> Result<Task> {
    let need_channels = channels_of(tx, &req.needs).await?;
    if let Some(c) = need_channels.values().find(|c| !tx.holds(c)) {
        return Err(Error::internal(format!(
            "tasks::create without the lock on {c}"
        )));
    }
    let title = title_of(&req);
    let msg = log::post_message(
        tx,
        by,
        &req.channel,
        log::NewMessage {
            text: req.text.clone(),
            data: req.data,
            files: vec![],
            labels: req.labels,
            thread: None,
        },
    )
    .await?;
    let mut needs = req.needs;
    needs.sort();
    needs.dedup();
    let new = core::NewTask {
        id: msg.id,
        channel: req.channel,
        title,
        text: req.text.clone(),
        owner: by.principal.clone(),
        origin,
        assignee: req.assignee.unwrap_or_else(Principal::open),
        needs,
        deadline: req.deadline,
        max_attempts: req.max_attempts,
        budget_usd: req.budget_usd,
        check: req.check,
    };
    let mut c = core::Ctx::new(now(tx).await?, None);
    c.channel = log::settings(tx, &new.channel).await?;
    c.needs_done = all_completed(tx, &new.needs).await?;
    let tr = core::create(new, &c).map_err(refused)?;
    let t = tr.task;
    sqlx::query(
        "insert into tasks (id, channel, state, owner, assignee, epoch, due_at, created_at,
             updated_at, search, body, origin)
         values ($1, $2, $3, $4, $5, 0, $6, $7, $7,
             to_tsvector('simple', $8 || ' ' || $9), $10, $11)",
    )
    .bind(t.id.uuid())
    .bind(t.channel.as_str())
    .bind(t.state.as_str())
    .bind(t.owner.to_string())
    .bind(t.assignee.to_string())
    .bind(t.due.map(|d| d.at.get()))
    .bind(t.created_at.get())
    .bind(&t.title)
    .bind(&req.text)
    .bind(serde_json::to_value(&t)?)
    .bind(t.origin.as_ref().map(ToString::to_string))
    .execute(&mut **tx)
    .await?;
    set_needs(tx, t.id, &t.needs).await?;
    append(tx, by, &t, &tr.events).await?;
    Ok(t)
}

/// The origin of a task `caller` posts, from who it is
/// ([`core::origin_of`]): an attempt token's is the origin of the task its
/// claim is on, an agent's own key's is its owner, a person's or a service
/// account's is itself.
pub async fn origin_for(
    conn: &mut PgConnection,
    caller: &stafet_kernel::Caller,
) -> Result<Option<Principal>> {
    if let Some(a) = &caller.attempt {
        let parent = load(conn, a.task).await?.and_then(|t| t.origin);
        return Ok(core::origin_of(core::Poster::Attempt {
            parent: parent.as_ref(),
        }));
    }
    Ok(core::origin_of(if caller.principal.is_account() {
        core::Poster::Account(&caller.principal)
    } else {
        core::Poster::Agent {
            owner: caller.account(),
        }
    }))
}
