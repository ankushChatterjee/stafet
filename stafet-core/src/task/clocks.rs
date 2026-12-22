//! The clocks: which one is due next, and what each does when it fires.
//! Adding one is a variant of `DueKind`, a line in `due_at`, and an arm in
//! `fire_into`.

use stafet_proto::{ClaimEnd, Due, DueKind, EventKind, Hold, HoldKind, Task, TaskState, Timestamp};

use super::{
    Command, Ctx, Refusal, TaskEvent, Transition, apply, end_claim,
    rules::{push, return_to_author},
};

/// The earliest clock that applies to `t`. A `start` or `needs` clock that
/// `t.due` already holds is kept; `apply` clears it when it should restart.
pub fn next_due(t: &Task, ctx: &Ctx) -> Option<Due> {
    DueKind::ALL
        .into_iter()
        .filter_map(|kind| due_at(t, ctx, kind).map(|at| Due { at, kind }))
        .min_by_key(|d| (d.at, d.kind))
}

fn due_at(t: &Task, ctx: &Ctx, kind: DueKind) -> Option<Timestamp> {
    let kept = t.due.filter(|d| d.kind == kind).map(|d| d.at);
    let claimed = || t.holder.as_ref().filter(|_| t.state == TaskState::Claimed);
    match kind {
        DueKind::Needs => kept.filter(|_| t.state == TaskState::Waiting),
        DueKind::Start => (t.state == TaskState::Ready && t.assignee.is_named_agent())
            .then(|| kept.unwrap_or(ctx.now.plus_secs(ctx.channel.start_deadline))),
        DueKind::Lease => claimed()?.lease_until,
        DueKind::Attempt => {
            let h = claimed().filter(|h| h.agent.is_agent())?;
            let secs = ctx.agent.as_ref()?.limits.attempt?;
            Some(h.since.plus_secs(secs))
        }
        DueKind::Deadline => matches!(
            t.state,
            TaskState::Waiting | TaskState::Ready | TaskState::Claimed
        )
        .then_some(t.deadline)
        .flatten(),
    }
}

/// Fires the `kind` clock of `task`, as the board. Refused if it is not
/// the clock due, or not yet: the sweep read the row before it locked it.
pub fn fire(task: &Task, kind: DueKind, ctx: &Ctx) -> Result<Transition, Refusal> {
    apply(task, Command::Fire(kind), ctx)
}

pub(super) fn fire_into(
    t: &mut Task,
    kind: DueKind,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
    if !t.due.is_some_and(|d| d.kind == kind && d.at <= ctx.now) {
        return Err(Refusal::new(
            stafet_proto::ErrorCode::Conflict,
            format!("the {} clock is not due", kind.as_str()),
        ));
    }
    let expired = |t: &Task, ev: &mut Vec<TaskEvent>, reason: Option<&str>, ended| {
        push(
            ev,
            t,
            EventKind::TaskExpired,
            reason.map(str::to_owned),
            ended,
        );
        if let Some(e) = ev.last_mut() {
            e.data.clock = Some(kind);
        }
    };
    match kind {
        DueKind::Needs => {
            if t.state == TaskState::Waiting && ctx.needs_done {
                t.state = TaskState::Ready;
                push(ev, t, EventKind::TaskReady, None, None);
            }
        }
        DueKind::Start => {
            if t.state != TaskState::Ready || !t.assignee.is_named_agent() {
                return Ok(());
            }
            // Busy is not absent: wait another round, unless it could not
            // take the task when free either.
            if ctx.refused.is_none()
                && let Some(a) = &ctx.agent
                && a.is_full()
            {
                return Ok(());
            }
            if !t.tried.contains(&t.assignee) {
                t.tried.push(t.assignee.clone());
            }
            let why = match &ctx.refused {
                Some(r) => format!("{} may not take it: {r}", t.assignee),
                None => format!("{} did not start it in time", t.assignee),
            };
            expired(t, ev, Some("not started in time"), None);
            return_to_author(t, &why);
            push(ev, t, EventKind::TaskReturned, Some(why), None);
        }
        DueKind::Lease | DueKind::Attempt => {
            if t.state != TaskState::Claimed {
                return Ok(());
            }
            let ended = end_claim(t, ClaimEnd::Expired);
            if t.attempts >= t.max_attempts {
                t.state = TaskState::Blocked;
                t.hold = Some(Hold {
                    request: None,
                    kind: HoldKind::Attempts,
                    text: "the last attempt ran out of time, and attempts ran out".into(),
                });
            } else {
                t.state = TaskState::Ready;
            }
            let reason = (kind == DueKind::Attempt).then_some("timeout");
            expired(t, ev, reason, ended);
        }
        DueKind::Deadline => {
            let ended = end_claim(t, ClaimEnd::Expired);
            t.state = TaskState::Blocked;
            t.hold = Some(Hold {
                request: None,
                kind: HoldKind::Deadline,
                text: "the deadline passed".into(),
            });
            expired(t, ev, None, ended);
        }
    }
    Ok(())
}
