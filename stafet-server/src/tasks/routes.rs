//! Making, listing and reading tasks.

use std::collections::{BTreeSet, HashMap};

use axum::{Json, extract::State, http::StatusCode, response::Response};
use sqlx::{Postgres, QueryBuilder};
use stafet_kernel::{Caller, Ctx, Error, Path, Query, Result, Write};
use stafet_proto::{
    ChannelPath, Id, IdKind, Principal, Task, Verb,
    api::tasks::{
        BatchTask, CreateBatch, CreateTask, MAX_BATCH, NeedRef, StateFilter, Tasks, TasksQuery,
    },
};

use super::{actions::visible, store};
use crate::policies::gate::{self, Ask, Gate};

/// The states `GET /tasks` lists by default. The same list as the
/// `tasks_open` index, so the planner can use it.
const OPEN: &str = "('waiting', 'ready', 'claimed', 'blocked')";

/// Checks a new task's access and answers the channels to lock: its own
/// and its needs'. The caller posts in the channel, an agent it names may
/// take what the caller posts there, and the caller may read every need. An
/// open task's agents are asked about at each offer and claim.
async fn prepare(
    ctx: &Ctx,
    caller: &Caller,
    channel: &ChannelPath,
    assignees: impl IntoIterator<Item = Option<&Principal>>,
    needs: &[Id],
) -> Result<BTreeSet<ChannelPath>> {
    caller.require_on_channel(Verb::Post, channel)?;
    let named: BTreeSet<&Principal> = assignees
        .into_iter()
        .flatten()
        .filter(|a| a.is_named_agent())
        .collect();
    if !named.is_empty() {
        let mut conn = ctx.conn().await?;
        let origin = store::origin_for(&mut conn, caller).await?;
        let any = Id::new(IdKind::Message);
        let ask = Ask::new(any, channel, &caller.principal, origin.as_ref());
        let gate = Gate::load(&mut conn, named.iter().copied(), &[ask]).await?;
        for a in named {
            let d = gate.ask(a, &ask)?;
            if !d.allowed() {
                return Err(gate::refusal(a, &d));
            }
        }
    }
    let mut locks = BTreeSet::from([channel.clone()]);
    if !needs.is_empty() {
        let mut conn = ctx.conn().await?;
        for (id, c) in store::channels_of(&mut conn, needs).await? {
            if !caller.can_on_channel(Verb::Read, &c) {
                return Err(Error::not_found(format!("no task {id}")));
            }
            locks.insert(c);
        }
    }
    Ok(locks)
}

pub(super) async fn create(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<CreateTask>,
) -> Result<Response> {
    let req = w.body;
    let locks = prepare(
        &ctx,
        &caller,
        &req.channel,
        [req.assignee.as_ref()],
        &req.needs,
    )
    .await?;
    let mut tx = ctx.begin(&locks).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let origin = store::origin_for(&mut tx, &caller).await?;
    let t = store::create(&mut tx, &caller.actor(), origin, req).await?;
    tx.commit_with(StatusCode::CREATED, &t).await
}

/// The batch's tasks in an order where each comes after the ones it
/// needs by key; refused if keys repeat, are unknown, or form a cycle.
fn order(tasks: &[BatchTask]) -> Result<Vec<usize>> {
    let mut by_key = HashMap::new();
    for (i, t) in tasks.iter().enumerate() {
        if let Some(k) = &t.key
            && by_key.insert(k.as_str(), i).is_some()
        {
            return Err(Error::invalid(format!("key {k:?} is used twice")));
        }
    }
    let mut deps: Vec<Vec<usize>> = Vec::with_capacity(tasks.len());
    for t in tasks {
        let mut d = vec![];
        for n in &t.needs {
            if let NeedRef::Key { key } = n {
                d.push(*by_key.get(key.as_str()).ok_or_else(|| {
                    Error::invalid(format!(
                        "needs names key {key:?}, which is not in the batch"
                    ))
                })?);
            }
        }
        deps.push(d);
    }
    // Depth first; a task met again while its own needs are being placed
    // is a cycle.
    fn visit(i: usize, deps: &[Vec<usize>], mark: &mut [u8], out: &mut Vec<usize>) -> bool {
        match mark[i] {
            2 => return true,
            1 => return false,
            _ => {}
        }
        mark[i] = 1;
        if !deps[i].iter().all(|&d| visit(d, deps, mark, out)) {
            return false;
        }
        mark[i] = 2;
        out.push(i);
        true
    }
    let (mut mark, mut out) = (vec![0u8; tasks.len()], vec![]);
    for i in 0..tasks.len() {
        if !visit(i, &deps, &mut mark, &mut out) {
            return Err(Error::invalid("the batch's needs form a cycle"));
        }
    }
    Ok(out)
}

pub(super) async fn batch(
    State(ctx): State<Ctx>,
    caller: Caller,
    w: Write<CreateBatch>,
) -> Result<Response> {
    let CreateBatch { channel, tasks } = w.body;
    if tasks.is_empty() || tasks.len() > MAX_BATCH {
        return Err(Error::invalid(format!(
            "a batch has 1 to {MAX_BATCH} tasks"
        )));
    }
    let order = order(&tasks)?;
    let existing: Vec<Id> = tasks
        .iter()
        .flat_map(|t| &t.needs)
        .filter_map(|n| match n {
            NeedRef::Id(id) => Some(*id),
            NeedRef::Key { .. } => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let assignees = tasks.iter().map(|t| t.assignee.as_ref());
    let locks = prepare(&ctx, &caller, &channel, assignees, &existing).await?;
    let mut tx = ctx.begin(&locks).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    ctx.charge(&caller.principal, tasks.len() - 1);
    let actor = caller.actor();
    let origin = store::origin_for(&mut tx, &caller).await?;
    let mut made: Vec<Option<Task>> = vec![None; tasks.len()];
    let mut ids: HashMap<String, Id> = HashMap::new();
    let mut tasks: Vec<Option<BatchTask>> = tasks.into_iter().map(Some).collect();
    for i in order {
        let b = tasks[i]
            .take()
            .ok_or_else(|| Error::internal("batch order"))?;
        let needs = b
            .needs
            .into_iter()
            .map(|n| match n {
                NeedRef::Id(id) => Ok(id),
                NeedRef::Key { key } => ids
                    .get(&key)
                    .copied()
                    .ok_or_else(|| Error::internal("batch order")),
            })
            .collect::<Result<Vec<_>>>()?;
        let req = CreateTask {
            channel: channel.clone(),
            title: b.title,
            text: b.text,
            assignee: b.assignee,
            labels: b.labels,
            needs,
            deadline: b.deadline,
            max_attempts: b.max_attempts,
            budget_usd: b.budget_usd,
            check: b.check,
            data: b.data,
        };
        let t = store::create(&mut tx, &actor, origin.clone(), req).await?;
        if let Some(k) = b.key {
            ids.insert(k, t.id);
        }
        made[i] = Some(t);
    }
    let tasks = made.into_iter().flatten().collect();
    tx.commit_with(StatusCode::CREATED, &Tasks { tasks, next: None })
        .await
}

pub(super) async fn get(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<Task>> {
    let id = Id::parse_as(IdKind::Message, &id)?;
    let mut conn = ctx.conn().await?;
    match store::load(&mut conn, id).await? {
        Some(t) if visible(&caller, &t) => Ok(Json(t)),
        _ => Err(Error::not_found(format!("no task {id}"))),
    }
}

/// Newest first. Each filter is a condition only when given, so the
/// planner picks the index that fits. Tasks the caller may not read are
/// dropped after the page is read; `next` still moves past them.
pub(super) async fn list(
    State(ctx): State<Ctx>,
    caller: Caller,
    Query(q): Query<TasksQuery>,
) -> Result<Json<Tasks>> {
    let limit = q.limit.unwrap_or(50).clamp(1, 200);
    let label = q.label()?;
    let mut b: QueryBuilder<Postgres> = QueryBuilder::new("select body from tasks t where true");
    if let Some(u) = &q.under {
        // `web` and everything under `web/`: '0' is the byte after '/'.
        b.push(" and (t.channel = ")
            .push_bind(u.as_str())
            .push(" or (t.channel > ")
            .push_bind(format!("{u}/"))
            .push(" and t.channel < ")
            .push_bind(format!("{u}0"))
            .push("))");
    }
    match q.state.unwrap_or_default() {
        StateFilter::Open => {
            b.push(format!(" and t.state in {OPEN}"));
        }
        StateFilter::All => {}
        StateFilter::Only(s) => {
            b.push(" and t.state = ").push_bind(s.as_str());
        }
    }
    if let Some(a) = &q.assignee {
        b.push(" and t.assignee = ").push_bind(a.to_string());
    }
    if let Some(o) = &q.owner {
        b.push(" and t.owner = ").push_bind(o.to_string());
    }
    if let Some((k, v)) = label {
        b.push(" and exists (select from message_labels l where l.message = t.id and l.key = ")
            .push_bind(k.to_owned())
            .push(" and l.value = ")
            .push_bind(v.to_owned())
            .push(")");
    }
    if let Some(text) = q.text.as_deref().filter(|t| !t.trim().is_empty()) {
        b.push(" and t.search @@ plainto_tsquery('simple', ")
            .push_bind(text.to_owned())
            .push(")");
    }
    if let Some(after) = &q.after {
        let after = Id::parse_as(IdKind::Message, after)?;
        b.push(" and t.id < ").push_bind(after.uuid());
    }
    b.push(" order by t.id desc limit ")
        .push_bind(i64::from(limit));
    let mut conn = ctx.conn().await?;
    let bodies: Vec<serde_json::Value> = b.build_query_scalar().fetch_all(&mut *conn).await?;
    let full = bodies.len() == limit as usize;
    let mut tasks = Vec::with_capacity(bodies.len());
    let mut last = None;
    for body in bodies {
        let t: Task = serde_json::from_value(body)?;
        last = Some(t.id);
        if visible(&caller, &t) {
            tasks.push(t);
        }
    }
    let next = last.filter(|_| full).map(|id| id.to_string());
    Ok(Json(Tasks { tasks, next }))
}
