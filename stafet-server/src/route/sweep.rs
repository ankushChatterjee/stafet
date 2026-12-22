//! The return clock, run by every copy: for each due revision, lock the
//! task's channel, look again, and do what `stafet_core::route::on_return`
//! says: wait, show the next wave now, or return the task to its author.

use sqlx::Row;
use stafet_core::route::{self as rules, OnReturn, ReturnCheck, Seen};
use stafet_kernel::{BoxFuture, Ctx, Result, Sweep};
use stafet_proto::{ChannelPath, Id, IdKind, Principal, TaskState, Timestamp};
use time::OffsetDateTime;

use super::{gate, timing};
use crate::{directory, tasks};

pub(super) struct Returns;

const BATCH: i64 = 100;

impl Sweep for Returns {
    fn name(&self) -> &'static str {
        "route.returns"
    }

    fn run<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<usize>> {
        Box::pin(async move {
            let due = sqlx::query(
                "select r.task, r.revision, t.channel from route_revisions r
                     join tasks t on t.id = r.task
                 where r.return_at <= now() order by r.return_at limit $1",
            )
            .bind(BATCH)
            .fetch_all(ctx.pool())
            .await?;
            let mut fired = 0;
            for row in due {
                let id = Id::from_uuid(IdKind::Message, row.get("task"))
                    .map_err(|e| stafet_kernel::Error::internal(e.to_string()))?;
                let revision = u64::try_from(row.get::<i64, _>("revision")).unwrap_or(0);
                let channel: ChannelPath = row.get::<String, _>("channel").parse().map_err(
                    |e: stafet_proto::Invalid| stafet_kernel::Error::internal(e.to_string()),
                )?;
                let Some(mut tx) = ctx.try_begin([&channel]).await? else {
                    continue;
                };
                let rev = i64::try_from(revision).unwrap_or(i64::MAX);
                let Some(t) = tasks::load(&mut tx, id).await? else {
                    continue;
                };
                let head = sqlx::query(
                    "select written_at, clock_timestamp() as now from route_revisions
                     where task = $1 and revision = $2 and return_at <= now()",
                )
                .bind(id.uuid())
                .bind(rev)
                .fetch_optional(&mut *tx)
                .await?;
                let Some(head) = head else { continue };
                if t.revision != revision || t.state != TaskState::Ready || !t.assignee.is_open() {
                    sqlx::query("update route_revisions set return_at = null where task = $1 and revision = $2")
                        .bind(id.uuid())
                        .bind(rev)
                        .execute(&mut *tx)
                        .await?;
                    tx.commit().await?;
                    continue;
                }
                let now = Timestamp::new(head.get::<OffsetDateTime, _>("now"));
                let offered_at = Timestamp::new(head.get::<OffsetDateTime, _>("written_at"));
                let offers = sqlx::query(
                    "select agent, wave, visible_at <= now() as shown from route_offers
                     where task = $1 and revision = $2",
                )
                .bind(id.uuid())
                .bind(rev)
                .fetch_all(&mut *tx)
                .await?;
                let offers: Vec<(Principal, u32, bool)> = offers
                    .iter()
                    .filter_map(|o| {
                        let agent: Principal = o.get::<String, _>("agent").parse().ok()?;
                        let wave = u32::try_from(o.get::<i32, _>("wave")).unwrap_or(0);
                        Some((agent, wave, o.get("shown")))
                    })
                    .filter(|(a, ..)| !t.tried.contains(a))
                    .collect();
                // Asked again before anything more is shown: an offer to an
                // agent that may no longer take the task counts for nothing.
                let agents: Vec<Principal> = offers.iter().map(|(a, ..)| a.clone()).collect();
                let weighed = gate::weigh(&mut tx, &t, &agents).await?;
                let refused = weighed.iter().any(|(_, why)| why.is_some());
                let mut visible = Vec::new();
                let mut next_wave: Option<u32> = None;
                for ((agent, wave, shown), (_, why)) in offers.into_iter().zip(&weighed) {
                    if why.is_some() {
                        continue;
                    }
                    if shown {
                        let a = directory::get(&mut tx, &agent).await?;
                        let (busy, online) = a.map_or((false, false), |a| {
                            (
                                stafet_core::capacity::is_busy(
                                    a.claimed,
                                    a.capacity,
                                    a.limits.concurrent,
                                ),
                                a.online,
                            )
                        });
                        visible.push(Seen {
                            agent,
                            busy,
                            online,
                        });
                    } else {
                        next_wave = Some(next_wave.map_or(wave, |w| w.min(wave)));
                    }
                }
                let tm = timing();
                let nobody = visible.is_empty() && next_wave.is_none() && refused;
                let check = ReturnCheck {
                    now,
                    offered_at,
                    visible,
                    next_wave,
                };
                match rules::on_return(&check, &tm) {
                    OnReturn::Wait(at) => {
                        sqlx::query("update route_revisions set return_at = $3 where task = $1 and revision = $2")
                            .bind(id.uuid())
                            .bind(rev)
                            .bind(at.get())
                            .execute(&mut *tx)
                            .await?;
                    }
                    OnReturn::NextWave(w) => {
                        // Wave `w` shows now; the clock is due again in
                        // `wave_secs` if another waits, else `return_secs`.
                        let w = i32::try_from(w).unwrap_or(i32::MAX);
                        let more: bool = sqlx::query_scalar(
                            "select exists (select from route_offers
                                 where task = $1 and revision = $2 and wave > $3)",
                        )
                        .bind(id.uuid())
                        .bind(rev)
                        .bind(w)
                        .fetch_one(&mut *tx)
                        .await?;
                        sqlx::query(
                            "update route_offers set visible_at = $4
                             where task = $1 and revision = $2 and wave = $3",
                        )
                        .bind(id.uuid())
                        .bind(rev)
                        .bind(w)
                        .bind(now.get())
                        .execute(&mut *tx)
                        .await?;
                        sqlx::query("update route_revisions set return_at = $3 where task = $1 and revision = $2")
                            .bind(id.uuid())
                            .bind(rev)
                            .bind(rules::due_after(now, more, &tm).get())
                            .execute(&mut *tx)
                            .await?;
                    }
                    OnReturn::Return(reason) => {
                        let reason = if nobody {
                            gate::refusals(&weighed)
                        } else {
                            reason
                        };
                        tasks::return_ready(&mut tx, &t, reason).await?;
                    }
                }
                tx.commit().await?;
                fired += 1;
            }
            Ok(fired)
        })
    }

    fn batch(&self) -> usize {
        BATCH as usize
    }
}
