//! The clocks, fired by every copy. A sweep reads due rows without locks,
//! try-locks each one's channel, reads it again and fires; a channel
//! another copy holds is left for the next run. See `docs/05_clocks.md`.

use std::sync::Arc;

use sqlx::Row;
use stafet_core::{self as core, Command};
use stafet_kernel::{Actor, BoxFuture, Ctx, Result, Sweep};
use stafet_proto::{ChannelPath, Id, IdKind, TaskState};

use super::{Shared, store};

/// Fires `due_at` clocks that have passed.
pub(super) struct Due(pub(super) Arc<Shared>);

/// Readies the dependents of completed tasks.
pub(super) struct NeedsDone(pub(super) Arc<Shared>);

/// Cancels the tasks still open in closed channels.
pub(super) struct Closed(pub(super) Arc<Shared>);

const BATCH: usize = 100;

async fn rows(ctx: &Ctx, sql: &'static str) -> Result<Vec<(Id, ChannelPath)>> {
    let rows = sqlx::query(sql)
        .bind(BATCH as i64)
        .fetch_all(ctx.pool())
        .await?;
    rows.iter()
        .map(|r| {
            Ok((
                Id::from_uuid(IdKind::Message, r.get("id")).map_err(store::stored)?,
                r.get::<String, _>("channel")
                    .parse()
                    .map_err(store::stored)?,
            ))
        })
        .collect()
}

impl Sweep for Due {
    fn name(&self) -> &'static str {
        "tasks.due"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let due = rows(
                ctx,
                "select id, channel from tasks where due_at <= now() order by due_at limit $1",
            )
            .await?;
            let mut fired = 0;
            for (id, channel) in due {
                let Some(mut tx) = ctx.try_begin([&channel]).await? else {
                    continue;
                };
                let Some(before) = store::load(&mut tx, id).await? else {
                    continue;
                };
                let Some(due) = before.due else { continue };
                let lease = self.0.settings.lease_secs;
                let agent = store::agent_for_start(&mut tx, &before, due.kind).await?;
                let starts = agent.is_some();
                let mut c = store::rule_ctx(&mut tx, &before, None, lease, None, agent).await?;
                if starts {
                    // So a task that goes back unstarted says why.
                    c.refused =
                        crate::policies::gate::refused(&mut tx, &before.assignee, &before).await?;
                }
                // Refused when the row moved on since it was read.
                let Ok(tr) = core::fire(&before, due.kind, &c) else {
                    continue;
                };
                store::save(&mut tx, &tr.task).await?;
                store::append(&mut tx, &Actor::system(), &tr.task, &tr.events).await?;
                store::after(&mut tx, &before, &tr.task, c.now).await?;
                tx.commit().await?;
                fired += 1;
            }
            Ok(fired)
        })
    }

    fn batch(&self) -> usize {
        BATCH
    }
}

impl Sweep for NeedsDone {
    fn name(&self) -> &'static str {
        "tasks.needs"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let queued = rows(
                ctx,
                "select q.task as id, t.channel from task_needs_done q join tasks t on t.id = q.task
                 limit $1",
            )
            .await?;
            let mut done = 0;
            for (id, channel) in queued {
                let Some(mut tx) = ctx.try_begin([&channel]).await? else {
                    continue;
                };
                let taken = sqlx::query("delete from task_needs_done where task = $1")
                    .bind(id.uuid())
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
                let Some(before) = store::load(&mut tx, id).await? else {
                    continue;
                };
                if taken == 1 && before.state == TaskState::Waiting {
                    let lease = self.0.settings.lease_secs;
                    let c = store::rule_ctx(&mut tx, &before, None, lease, None, None).await?;
                    // The needs clock is due now; fire it in the same write.
                    let marked =
                        core::apply(&before, Command::NeedDone, &c).map_err(store::refused)?;
                    let tr = core::fire(&marked.task, stafet_proto::DueKind::Needs, &c)
                        .map_err(store::refused)?;
                    store::save(&mut tx, &tr.task).await?;
                    store::append(&mut tx, &Actor::system(), &tr.task, &tr.events).await?;
                    store::after(&mut tx, &before, &tr.task, c.now).await?;
                }
                tx.commit().await?;
                done += 1;
            }
            Ok(done)
        })
    }

    fn batch(&self) -> usize {
        BATCH
    }
}

impl Sweep for Closed {
    fn name(&self) -> &'static str {
        "tasks.closed"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let open = rows(
                ctx,
                "select t.id, t.channel from channel_closed c join tasks t
                     on t.channel = c.channel or starts_with(t.channel, c.channel || '/')
                 where not c.settled and t.state in ('waiting', 'ready', 'claimed', 'blocked')
                 limit $1",
            )
            .await?;
            if open.is_empty() {
                // A task posted under it as it closed can still commit, so
                // it is watched for a minute after.
                sqlx::query(
                    "update channel_closed set settled = true
                     where not settled and closed_at < now() - interval '1 minute'",
                )
                .execute(ctx.pool())
                .await?;
            }
            let mut done = 0;
            for (id, channel) in open {
                let Some(mut tx) = ctx.try_begin([&channel]).await? else {
                    continue;
                };
                // Read again under the lock: it may have been opened since.
                let Some(at) = crate::log::store::closed(&mut tx, &channel).await? else {
                    continue;
                };
                let Some(before) = store::load(&mut tx, id).await? else {
                    continue;
                };
                let by: String =
                    sqlx::query_scalar("select closed_by from channel_closed where channel = $1")
                        .bind(at.as_str())
                        .fetch_one(&mut *tx)
                        .await?;
                let by = core::Actor {
                    principal: by.parse().map_err(store::stored)?,
                    account: None,
                    via: None,
                    attempt: None,
                    manages: true,
                };
                let lease = self.0.settings.lease_secs;
                let c = store::rule_ctx(&mut tx, &before, Some(by), lease, None, None).await?;
                let cancel = Command::Cancel {
                    reason: Some(format!("{at} was closed")),
                };
                // Refused when it finished since it was read.
                let Ok(tr) = core::apply(&before, cancel, &c) else {
                    continue;
                };
                store::save(&mut tx, &tr.task).await?;
                store::append(&mut tx, &Actor::system(), &tr.task, &tr.events).await?;
                store::after(&mut tx, &before, &tr.task, c.now).await?;
                tx.commit().await?;
                done += 1;
            }
            Ok(done)
        })
    }

    fn batch(&self) -> usize {
        BATCH
    }
}
