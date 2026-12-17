//! One arm per command. Each changes `t` in place or refuses; `apply`
//! recomputes the clock and the time afterwards.

use stafet_proto::{
    ClaimEnd, Due, DueKind, ErrorCode, EventKind, Hold, HoldKind, Holder, Outcome, Principal, Task,
    TaskState,
    api::tasks::{AssignTo, CheckResult},
    serde_json::Value,
};

use super::{Actor, Command, Ctx, Refusal, TaskEvent, clocks, end_claim, event};

pub(super) fn run(
    t: &mut Task,
    cmd: Command,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
    use Command as C;
    match cmd {
        C::Claim => claim(t, ctx, ev),
        C::Renew { spent_usd } => renew(t, spent_usd, ctx, ev),
        C::Complete { text, data, check } => complete(t, text, data, check, ctx, ev),
        C::Fail { text, retry, kind } => {
            let by = acting_on_own(t, ctx, "fail")?;
            let reason = kind.map(|k| k.as_str().to_owned());
            let ended = end_claim(t, ClaimEnd::Failed);
            if !retry {
                t.state = TaskState::Failed;
                t.hold = None;
                t.outcome = Some(outcome(t, TaskState::Failed, text, None, by, ctx));
            } else if t.attempts >= t.max_attempts {
                t.state = TaskState::Blocked;
                t.hold = Some(Hold {
                    kind: HoldKind::Attempts,
                    text: format!("attempts ran out; the last said: {text}"),
                });
            } else {
                t.state = TaskState::Ready;
            }
            push(ev, t, EventKind::TaskFailed, reason, ended);
            Ok(())
        }
        C::Release { reason } => {
            holder_only(ctx, "release")?;
            give_back_attempt(t);
            let ended = end_claim(t, ClaimEnd::Released);
            t.state = TaskState::Ready;
            push(ev, t, EventKind::TaskReleased, reason, ended);
            Ok(())
        }
        C::Pass { reason } => pass(t, reason, ctx, ev),
        C::Block { hold } => {
            let by = actor(ctx)?;
            if by.attempt.is_none() && !by.manages {
                return Err(Refusal::forbidden(
                    "blocking a task takes its live claim, its owner, or manage on its channel",
                ));
            }
            if !matches!(
                t.state,
                TaskState::Waiting | TaskState::Ready | TaskState::Claimed
            ) {
                return Err(Refusal::state(t, "block"));
            }
            let ended = end_claim(t, ClaimEnd::Blocked);
            t.state = TaskState::Blocked;
            t.hold = Some(hold);
            push(ev, t, EventKind::TaskBlocked, None, ended);
            Ok(())
        }
        C::Unblock { text } => {
            let by = actor(ctx)?;
            if !(by.manages || is_assigned_person(t, by)) {
                return Err(Refusal::forbidden(
                    "unblocking takes the task's owner, its assigned person, or manage on its channel",
                ));
            }
            if t.state != TaskState::Blocked {
                return Err(Refusal::state(t, "unblock"));
            }
            start_over(t, ctx);
            push(ev, t, EventKind::TaskUnblocked, text, None);
            Ok(())
        }
        C::Assign { to, reason } => assign(t, to, reason, ctx, ev),
        C::SetNeeds { needs } => {
            managers_only(ctx, "set what a task needs")?;
            if t.state == TaskState::Claimed || t.state.is_terminal() {
                return Err(Refusal::state(t, "change the needs of"));
            }
            if needs.contains(&t.id) {
                return Err(Refusal::new(
                    ErrorCode::Invalid,
                    "a task cannot need itself",
                ));
            }
            t.needs = needs;
            if t.state != TaskState::Blocked {
                t.state = waiting_or_ready(ctx);
            }
            push(ev, t, EventKind::TaskNeedsSet, None, None);
            Ok(())
        }
        C::Preempt { reason } => {
            managers_only(ctx, "preempt")?;
            if t.state != TaskState::Claimed {
                return Err(Refusal::state(t, "preempt"));
            }
            give_back_attempt(t);
            let ended = end_claim(t, ClaimEnd::Preempted);
            t.state = TaskState::Ready;
            push(ev, t, EventKind::TaskReleased, Some(reason), ended);
            Ok(())
        }
        C::Cancel { reason } => {
            let by = managers_only(ctx, "cancel")?;
            if t.state.is_terminal() {
                return Err(Refusal::state(t, "cancel"));
            }
            let ended = end_claim(t, ClaimEnd::Preempted);
            t.state = TaskState::Canceled;
            t.hold = None;
            let text = reason.clone().unwrap_or_default();
            t.outcome = Some(outcome(t, TaskState::Canceled, text, None, by, ctx));
            push(ev, t, EventKind::TaskCanceled, reason, ended);
            Ok(())
        }
        C::Reopen { reason } => {
            managers_only(ctx, "reopen")?;
            if !t.state.is_terminal() {
                return Err(Refusal::state(t, "reopen"));
            }
            start_over(t, ctx);
            push(ev, t, EventKind::TaskReopened, reason, None);
            Ok(())
        }
        C::NeedDone => {
            if t.state == TaskState::Waiting {
                t.due = Some(Due {
                    at: ctx.now,
                    kind: DueKind::Needs,
                });
            }
            Ok(())
        }
        C::Fire(kind) => {
            if ctx.by.is_some() {
                return Err(Refusal::forbidden("only the board fires a clock"));
            }
            clocks::fire_into(t, kind, ctx, ev)
        }
    }
}

fn claim(t: &mut Task, ctx: &Ctx, ev: &mut Vec<TaskEvent>) -> Result<(), Refusal> {
    let by = actor(ctx)?;
    match t.state {
        TaskState::Ready => {}
        TaskState::Claimed => {
            return Err(Refusal::new(
                ErrorCode::AlreadyClaimed,
                "someone else claimed this task first",
            ));
        }
        _ => return Err(Refusal::state(t, "claim")),
    }
    if by.principal != t.assignee {
        return Err(Refusal::forbidden(
            "only the assignee claims a task; assign it first",
        ));
    }
    if t.attempts >= t.max_attempts {
        return Err(Refusal::new(
            ErrorCode::Conflict,
            "this task has used all its attempts; unblock or reopen it",
        ));
    }
    let lease_until = if by.principal.is_agent() {
        let agent = ctx.agent.as_ref().ok_or_else(|| {
            Refusal::new(ErrorCode::Internal, "the agent's limits were not loaded")
        })?;
        if agent.live_claims >= agent.limits.concurrent {
            return Err(Refusal::new(
                ErrorCode::Busy,
                format!(
                    "{} already holds {} claims, its limit",
                    by.principal, agent.limits.concurrent
                ),
            ));
        }
        Some(ctx.now.plus_secs(ctx.lease_secs))
    } else {
        // A person's claim has no lease: nothing would renew it.
        None
    };
    t.epoch += 1;
    t.attempts += 1;
    t.state = TaskState::Claimed;
    t.holder = Some(Holder {
        agent: by.principal.clone(),
        via: by.via.clone(),
        epoch: t.epoch,
        since: ctx.now,
        lease_until,
        spent_usd: 0.0,
    });
    push(ev, t, EventKind::TaskClaimed, None, None);
    Ok(())
}

fn renew(
    t: &mut Task,
    spent_usd: Option<f64>,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
    holder_only(ctx, "renew")?;
    let Some(holder) = t.holder.as_mut() else {
        return Err(Refusal::stale());
    };
    if let Some(spent) = spent_usd {
        if !(spent.is_finite() && spent >= 0.0) {
            return Err(Refusal::new(
                ErrorCode::Invalid,
                "spent_usd is a number of dollars, 0 or more",
            ));
        }
        // Renewals report the attempt's total; the task keeps the sum.
        t.spent_usd += (spent - holder.spent_usd).max(0.0);
        holder.spent_usd = holder.spent_usd.max(spent);
    }
    if let Some(l) = holder.lease_until.as_mut() {
        *l = ctx.now.plus_secs(ctx.lease_secs);
    }
    if let Some(budget) = t.budget_usd
        && t.spent_usd > budget
    {
        let ended = end_claim(t, ClaimEnd::Blocked);
        t.state = TaskState::Blocked;
        t.hold = Some(Hold {
            kind: HoldKind::Budget,
            text: format!("spent ${:.2} of a ${budget:.2} budget", t.spent_usd),
        });
        push(ev, t, EventKind::TaskBlocked, None, ended);
    }
    Ok(())
}

fn complete(
    t: &mut Task,
    text: String,
    data: Option<Value>,
    check: Option<CheckResult>,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
    let by = acting_on_own(t, ctx, "complete")?;
    if t.check.is_some() {
        let via_runner = t
            .holder
            .as_ref()
            .and_then(|h| h.via.as_ref())
            .is_some_and(|v| v.kind() == stafet_proto::PrincipalKind::Runner);
        if !via_runner {
            return Err(Refusal::new(
                ErrorCode::Conflict,
                "this task has a check, which only a runner can run; claim it through one",
            ));
        }
        match check {
            Some(CheckResult { exit: 0 }) => {}
            Some(CheckResult { exit }) => {
                return Err(Refusal::new(
                    ErrorCode::Conflict,
                    format!("the check exited {exit}; fail the task with kind check instead"),
                ));
            }
            None => {
                return Err(Refusal::new(
                    ErrorCode::Invalid,
                    "this task has a check; send its result as check.exit",
                ));
            }
        }
    }
    let ended = end_claim(t, ClaimEnd::Completed);
    t.state = TaskState::Completed;
    t.hold = None;
    t.outcome = Some(outcome(t, TaskState::Completed, text, data, by, ctx));
    push(ev, t, EventKind::TaskCompleted, None, ended);
    Ok(())
}

fn pass(t: &mut Task, reason: String, ctx: &Ctx, ev: &mut Vec<TaskEvent>) -> Result<(), Refusal> {
    let by = acting_on_own(t, ctx, "pass")?;
    if t.state == TaskState::Claimed {
        give_back_attempt(t);
    }
    let ended = end_claim(t, ClaimEnd::Passed);
    if !t.tried.contains(&t.assignee) {
        t.tried.push(t.assignee.clone());
    }
    t.assigned_by = by.principal.clone();
    t.state = TaskState::Ready;
    if !t.assignee.is_inbox() {
        t.assignee = Principal::inbox();
    } else {
        to_person_or_hold(t, ctx, "the inbox passed it");
    }
    push(ev, t, EventKind::TaskPassed, Some(reason), ended);
    Ok(())
}

fn assign(
    t: &mut Task,
    to: AssignTo,
    reason: Option<String>,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
    let by = actor(ctx)?;
    let inbox_holds = by.attempt.is_some() && by.principal.is_inbox();
    if !(by.manages || inbox_holds) {
        return Err(Refusal::forbidden(
            "assigning takes the task's owner, manage on its channel, or the inbox's claim",
        ));
    }
    let to =
        match to {
            AssignTo::Principal(p) => p,
            AssignTo::Person => ctx.channel.person.clone().ok_or_else(|| {
                Refusal::new(ErrorCode::Conflict, "this channel has no person set")
            })?,
        };
    if !(to.is_agent() || to.is_user()) {
        return Err(Refusal::new(
            ErrorCode::Invalid,
            "a task is assigned to an agent or a person",
        ));
    }
    if t.state.is_terminal() {
        return Err(Refusal::state(t, "assign"));
    }
    if t.state == TaskState::Claimed {
        give_back_attempt(t);
        t.state = TaskState::Ready;
    }
    let why = if inbox_holds {
        ClaimEnd::Passed
    } else {
        ClaimEnd::Preempted
    };
    let ended = end_claim(t, why);
    t.tried.retain(|p| *p != to);
    t.assignee = to;
    t.assigned_by = by.principal.clone();
    push(ev, t, EventKind::TaskAssigned, reason, ended);
    Ok(())
}

/// Hands the task to the channel's person, or blocks it with a question
/// when there is none.
pub(super) fn to_person_or_hold(t: &mut Task, ctx: &Ctx, why: &str) {
    match &ctx.channel.person {
        Some(p) => {
            t.tried.retain(|x| x != p);
            t.assignee = p.clone();
        }
        None => {
            t.state = TaskState::Blocked;
            t.hold = Some(Hold {
                kind: HoldKind::Question,
                text: format!("{why}, and this channel has no person to give it to"),
            });
        }
    }
}

/// `unblock` and `reopen`: a fresh start, with attempts and `tried` reset.
/// A deadline that has passed is dropped, or it would block it again at once.
fn start_over(t: &mut Task, ctx: &Ctx) {
    t.attempts = 0;
    t.tried.clear();
    t.hold = None;
    if t.deadline.is_some_and(|d| d <= ctx.now) {
        t.deadline = None;
    }
    t.state = waiting_or_ready(ctx);
}

fn waiting_or_ready(ctx: &Ctx) -> TaskState {
    if ctx.needs_done {
        TaskState::Ready
    } else {
        TaskState::Waiting
    }
}

/// An attempt that ends through no fault of the work is not counted.
fn give_back_attempt(t: &mut Task) {
    t.attempts = t.attempts.saturating_sub(1);
}

fn outcome(
    t: &Task,
    state: TaskState,
    text: String,
    data: Option<Value>,
    by: &Actor,
    ctx: &Ctx,
) -> Outcome {
    Outcome {
        state,
        text,
        data,
        by: by.principal.clone(),
        via: by.via.clone(),
        epoch: t.epoch,
        at: ctx.now,
    }
}

pub(super) fn push(
    ev: &mut Vec<TaskEvent>,
    t: &Task,
    kind: EventKind,
    reason: Option<String>,
    ended: Option<ClaimEnd>,
) {
    let mut e = event(t, kind);
    e.data.reason = reason;
    e.data.ended = ended;
    if kind == EventKind::TaskCompleted || t.state.is_terminal() {
        e.data.outcome = t.outcome.clone();
    }
    ev.push(e);
}

fn actor(ctx: &Ctx) -> Result<&Actor, Refusal> {
    ctx.by
        .as_ref()
        .ok_or_else(|| Refusal::forbidden("this change needs a caller"))
}

fn holder_only<'a>(ctx: &'a Ctx, what: &str) -> Result<&'a Actor, Refusal> {
    let by = actor(ctx)?;
    if by.attempt.is_none() {
        return Err(Refusal::forbidden(&format!(
            "to {what} a task, use the attempt token of its claim"
        )));
    }
    Ok(by)
}

fn managers_only<'a>(ctx: &'a Ctx, what: &str) -> Result<&'a Actor, Refusal> {
    let by = actor(ctx)?;
    if !by.manages {
        return Err(Refusal::forbidden(&format!(
            "to {what} a task you must own it or manage its channel"
        )));
    }
    Ok(by)
}

fn is_assigned_person(t: &Task, by: &Actor) -> bool {
    by.principal.is_user() && by.principal == t.assignee
}

/// The live holder (checked by `apply`), or the person it is assigned to,
/// who may finish it without claiming.
fn acting_on_own<'a>(t: &Task, ctx: &'a Ctx, what: &str) -> Result<&'a Actor, Refusal> {
    let by = actor(ctx)?;
    if by.attempt.is_some() {
        return Ok(by);
    }
    let person_may = is_assigned_person(t, by)
        && match t.state {
            TaskState::Ready => true,
            TaskState::Claimed => t.holder.as_ref().is_some_and(|h| h.agent == by.principal),
            _ => false,
        };
    if person_may {
        return Ok(by);
    }
    if is_assigned_person(t, by) {
        return Err(Refusal::state(t, what));
    }
    Err(Refusal::forbidden(&format!(
        "to {what} a task, use the attempt token of its claim"
    )))
}
