//! One arm per command. Each changes `t` in place or refuses; `apply`
//! recomputes the clock and the time afterwards.

use stafet_proto::{
    Approval, ApprovalRequest, ClaimEnd, Due, DueKind, ErrorCode, EventKind, Hold, HoldKind,
    Holder, Outcome, Principal, Ran, Task, TaskState,
    api::tasks::{AssignTo, CheckResult},
    serde_json::Value,
};

use super::{Actor, AgentCtx, Command, Ctx, Refusal, TaskEvent, clocks, end_claim, event};

pub(super) fn run(
    t: &mut Task,
    cmd: Command,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
    use Command as C;
    match cmd {
        C::Claim { ran } => claim(t, ran, ctx, ev),
        C::Renew {
            spent_usd,
            harness,
            model,
        } => {
            let said = super::ran(harness, model)?;
            renew(t, spent_usd, said, ctx, ev)
        }
        C::Complete { text, data, check } => complete(t, text, data, check, ctx, ev),
        C::Fail { text, retry, kind } => {
            let by = acting_on_own(t, ctx, "fail")?;
            let reason = kind.map(|k| k.as_str().to_owned());
            let ran = ran_by(t);
            let ended = end_claim(t, ClaimEnd::Failed);
            if !retry {
                t.state = TaskState::Failed;
                t.hold = None;
                t.outcome = Some(outcome(t, TaskState::Failed, text, None, ran, by, ctx));
            } else if t.attempts >= t.max_attempts {
                t.state = TaskState::Blocked;
                t.hold = Some(Hold {
                    request: None,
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
        C::Block { mut hold } => {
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
            if let Some(request) = &hold.request {
                if hold.kind != HoldKind::Approval {
                    return Err(Refusal::new(
                        ErrorCode::Invalid,
                        "only an approval hold carries a request",
                    ));
                }
                hold.text = asked(&by.principal, request)?;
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
            let for_a_person = t
                .hold
                .as_ref()
                .is_some_and(|h| matches!(h.kind, HoldKind::Approval | HoldKind::Budget));
            if for_a_person && !by.principal.is_user() {
                return Err(Refusal::forbidden(
                    "only a person may clear an approval or budget hold",
                ));
            }
            start_over(t, ctx);
            push(ev, t, EventKind::TaskUnblocked, text, None);
            Ok(())
        }
        C::Approve => approve(t, ctx, ev),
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
            t.outcome = Some(outcome(t, TaskState::Canceled, text, None, None, by, ctx));
            push(ev, t, EventKind::TaskCanceled, reason, ended);
            Ok(())
        }
        C::Reopen { reason } => {
            managers_only(ctx, "reopen")?;
            if !t.state.is_terminal() {
                return Err(Refusal::state(t, "reopen"));
            }
            t.approvals.clear();
            start_over(t, ctx);
            push(ev, t, EventKind::TaskReopened, reason, None);
            Ok(())
        }
        C::Amend { text, data } => {
            let by = actor(ctx)?;
            if !matches!(t.state, TaskState::Completed | TaskState::Failed) {
                return Err(Refusal::state(t, "amend"));
            }
            let Some(o) = t.outcome.as_mut() else {
                return Err(Refusal::state(t, "amend"));
            };
            if o.by != by.principal {
                return Err(Refusal::forbidden(
                    "only the one that completed or failed a task amends its result",
                ));
            }
            if text.trim().is_empty() {
                return Err(Refusal::new(ErrorCode::Invalid, "the result is empty"));
            }
            o.text = text;
            if data.is_some() {
                o.data = data;
            }
            o.amended = Some(ctx.now);
            push(ev, t, EventKind::TaskAmended, None, None);
            Ok(())
        }
        C::Return { reason } => {
            if ctx.by.is_some() {
                return Err(Refusal::forbidden("only the board returns a task"));
            }
            if t.state != TaskState::Ready {
                return Err(Refusal::state(t, "return"));
            }
            return_to_author(t, &reason);
            push(ev, t, EventKind::TaskReturned, Some(reason), None);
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

fn claim(
    t: &mut Task,
    ran: Option<Ran>,
    ctx: &Ctx,
    ev: &mut Vec<TaskEvent>,
) -> Result<(), Refusal> {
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
    if t.assignee.is_open() {
        if !by.principal.is_named_agent() {
            return Err(Refusal::forbidden("an open task is claimed by an agent"));
        }
        if t.tried.contains(&by.principal) {
            return Err(Refusal::forbidden(&format!(
                "{} already tried or passed this task",
                by.principal
            )));
        }
    } else if by.principal != t.assignee {
        return Err(Refusal::forbidden(
            "only the assignee claims a task; assign it first",
        ));
    }
    if by.principal.is_agent()
        && let Some(why) = &ctx.refused
    {
        return Err(Refusal::forbidden(&format!(
            "{} may not take this task: {why}",
            by.principal
        )));
    }
    // After the policies' answer: an agent they refuse never gets an offer.
    if t.assignee.is_open() && !ctx.offered {
        return Err(Refusal::forbidden(&format!(
            "{} has no offer for this task that it can see yet",
            by.principal
        )));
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
        if agent.is_full() {
            return Err(Refusal::new(
                ErrorCode::Busy,
                format!(
                    "{} already holds {} claims, its limit",
                    by.principal,
                    crate::capacity::limit(agent.capacity, agent.limits.concurrent)
                ),
            ));
        }
        Some(ctx.now.plus_secs(ctx.lease_secs))
    } else {
        // A person's claim has no lease: nothing would renew it.
        None
    };
    // What the agent was declared as when it took the task: the attempt
    // runs on that, whatever is applied meanwhile.
    let (version, digest) = match ctx.agent.as_ref().filter(|_| by.principal.is_agent()) {
        Some(AgentCtx {
            version: Some((n, d)),
            ..
        }) => (Some(*n), Some(d.clone())),
        _ => (None, None),
    };
    t.epoch += 1;
    t.attempts += 1;
    t.state = TaskState::Claimed;
    t.holder = Some(Holder {
        agent: by.principal.clone(),
        account: by.account.clone(),
        via: by.via,
        epoch: t.epoch,
        since: ctx.now,
        lease_until,
        spent_usd: 0.0,
        ran,
        version,
        digest,
    });
    push(ev, t, EventKind::TaskClaimed, None, None);
    Ok(())
}

fn renew(
    t: &mut Task,
    spent_usd: Option<f64>,
    said: Option<Ran>,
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
    if let Some(said) = said {
        let was = holder.ran.take();
        let now = match &was {
            Some(w) => Ran {
                harness: said.harness.or_else(|| w.harness.clone()),
                reported: said.reported || w.reported,
                model: said.model.or_else(|| w.model.clone()),
            },
            None => said,
        };
        let changed = was.as_ref() != Some(&now);
        holder.ran = Some(now);
        if changed {
            push(ev, t, EventKind::TaskRunning, None, None);
        }
    }
    if let Some(budget) = t.budget_usd
        && t.spent_usd > budget
    {
        let ended = end_claim(t, ClaimEnd::Blocked);
        t.state = TaskState::Blocked;
        t.hold = Some(Hold {
            request: None,
            kind: HoldKind::Budget,
            text: format!("spent ${:.2} of a ${budget:.2} budget", t.spent_usd),
        });
        push(ev, t, EventKind::TaskBlocked, None, ended);
        return Ok(());
    }
    if let Some(why) = &ctx.refused {
        lose_claim(t, why, ev);
    }
    Ok(())
}

/// The agent may no longer have the task it holds. The attempt is not
/// counted: it did not fail. An open task is ready for whoever else may
/// take it; one named for the agent has nobody else, and goes back to its
/// author rather than to the agent again.
fn lose_claim(t: &mut Task, why: &str, ev: &mut Vec<TaskEvent>) {
    let Some(agent) = t
        .holder
        .as_ref()
        .map(|h| h.agent.clone())
        .filter(Principal::is_agent)
    else {
        return;
    };
    let why = format!("{agent} may no longer take it: {why}");
    give_back_attempt(t);
    let ended = end_claim(t, ClaimEnd::Refused);
    t.state = TaskState::Ready;
    push(ev, t, EventKind::TaskReleased, Some(why.clone()), ended);
    if !t.assignee.is_open() {
        return_to_author(t, &why);
        push(ev, t, EventKind::TaskReturned, Some(why), None);
    }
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
        // A session is a runner: only it runs a check.
        let via_runner = t.holder.as_ref().is_some_and(|h| h.via.is_some());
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
    let ran = ran_by(t);
    let ended = end_claim(t, ClaimEnd::Completed);
    t.state = TaskState::Completed;
    t.hold = None;
    t.outcome = Some(outcome(t, TaskState::Completed, text, data, ran, by, ctx));
    push(ev, t, EventKind::TaskCompleted, None, ended);
    Ok(())
}

fn pass(t: &mut Task, reason: String, ctx: &Ctx, ev: &mut Vec<TaskEvent>) -> Result<(), Refusal> {
    let by = acting_on_own(t, ctx, "pass")?;
    if t.state == TaskState::Claimed {
        give_back_attempt(t);
    }
    let ended = end_claim(t, ClaimEnd::Passed);
    // An open task's offers to others stand; a task named for one agent
    // or person has nobody else to go to, so it goes back to its author.
    let who = if t.assignee.is_open() {
        by.principal.clone()
    } else {
        t.assignee.clone()
    };
    if !t.tried.contains(&who) {
        t.tried.push(who.clone());
    }
    t.state = TaskState::Ready;
    push(ev, t, EventKind::TaskPassed, Some(reason.clone()), ended);
    if !t.assignee.is_open() {
        let why = format!("{who} passed it: {reason}");
        return_to_author(t, &why);
        push(ev, t, EventKind::TaskReturned, Some(why), None);
    }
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
    if !by.manages {
        return Err(Refusal::forbidden(
            "assigning takes the task's owner or manage on its channel",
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
    let ended = end_claim(t, ClaimEnd::Preempted);
    t.tried.retain(|p| *p != to);
    if t.state == TaskState::Blocked
        && t.hold
            .as_ref()
            .is_some_and(|h| h.kind == HoldKind::Returned)
    {
        // Naming someone for a returned task opens it again for them.
        t.hold = None;
        t.state = waiting_or_ready(ctx);
        t.revision += 1;
    }
    t.assignee = to;
    t.assigned_by = by.principal.clone();
    push(ev, t, EventKind::TaskAssigned, reason, ended);
    Ok(())
}

/// Longest request, as JSON, a person is asked to read.
const MAX_REQUEST: usize = 64 << 10;

/// The text of a hold that carries `request`.
fn asked(who: &Principal, request: &ApprovalRequest) -> Result<String, Refusal> {
    let invalid = |m: &str| Refusal::new(ErrorCode::Invalid, m);
    if request.kind.is_empty() || request.title.is_empty() {
        return Err(invalid("a request has a kind and a title"));
    }
    let input = match &request.input {
        Value::Null => String::new(),
        v => format!("\n{v}"),
    };
    if request.kind.len() + request.title.len() + input.len() > MAX_REQUEST {
        return Err(invalid("the request is too long to be approved"));
    }
    Ok(format!(
        "{who} asks to {}: {}{input}",
        request.kind, request.title
    ))
}

fn approve(t: &mut Task, ctx: &Ctx, ev: &mut Vec<TaskEvent>) -> Result<(), Refusal> {
    let by = actor(ctx)?;
    if !(by.principal.is_user() && (by.manages || is_assigned_person(t, by))) {
        return Err(Refusal::forbidden(
            "approving takes a person who owns the task, is assigned it, or has manage on its channel",
        ));
    }
    let hold = t
        .hold
        .as_ref()
        .filter(|h| t.state == TaskState::Blocked && h.kind == HoldKind::Approval);
    let Some(hold) = hold else {
        return Err(Refusal::state(t, "approve"));
    };
    let approval = Approval {
        asked: hold.text.clone(),
        request: hold.request.clone(),
        by: by.principal.clone(),
        at: ctx.now,
    };
    t.approvals.push(approval);
    start_over(t, ctx);
    push(
        ev,
        t,
        EventKind::TaskUnblocked,
        Some("approved".into()),
        None,
    );
    Ok(())
}

/// Blocks the task with a `returned` hold: its author decides what next
/// (unblock to offer it again, assign it to someone, or cancel it). It is
/// open again when it comes back, so the board offers it.
pub(super) fn return_to_author(t: &mut Task, why: &str) {
    t.state = TaskState::Blocked;
    t.assignee = Principal::open();
    t.hold = Some(Hold {
        request: None,
        kind: HoldKind::Returned,
        text: why.to_owned(),
    });
}

/// `unblock` and `reopen`: a fresh start, with attempts reset and a new
/// revision. `tried` is kept after a return, so the same agents are not
/// offered it again, and cleared otherwise.
/// A deadline that has passed is dropped, or it would block it again at once.
fn start_over(t: &mut Task, ctx: &Ctx) {
    let returned = t
        .hold
        .as_ref()
        .is_some_and(|h| h.kind == HoldKind::Returned);
    t.attempts = 0;
    if !returned {
        t.tried.clear();
    }
    t.revision += 1;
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
    ran: Option<Ran>,
    by: &Actor,
    ctx: &Ctx,
) -> Outcome {
    Outcome {
        state,
        text,
        data,
        by: by.principal.clone(),
        via: by.via,
        epoch: t.epoch,
        at: ctx.now,
        ran,
        amended: None,
    }
}

/// What runs the live claim, read before the claim ends.
fn ran_by(t: &Task) -> Option<Ran> {
    t.holder.as_ref()?.ran.clone()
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
    if matches!(kind, EventKind::TaskClaimed | EventKind::TaskRunning) {
        e.data.ran = ran_by(t);
    }
    if kind == EventKind::TaskClaimed {
        e.data.account = t.holder.as_ref().and_then(|h| h.account.clone());
    }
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
