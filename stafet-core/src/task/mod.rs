//! The task state machine (`docs/04_tasks.md`) and its clocks
//! (`docs/05_clocks.md`).
//!
//! One entry point, [`apply`], takes a task, a [`Command`] and what the
//! caller loaded into a [`Ctx`], and answers the new task and the events to
//! append, or a [`Refusal`]. Adding a command is a variant of [`Command`] and
//! an arm in `rules.rs`.

mod clocks;
mod needs;
mod origin;
mod rules;

use stafet_proto::{
    ApiError, ChannelPath, Check, ClaimEnd, ErrorCode, EventKind, Hold, Id, Limits, Principal, Ran,
    Task, TaskEventData, TaskState, Timestamp,
    api::log::ChannelSettings,
    api::tasks::{AssignTo, CheckResult, FailKind},
    serde_json::Value,
};

pub use clocks::{fire, next_due};
pub use needs::creates_cycle;
pub use origin::{Poster, origin_of};

/// Seconds a claim lasts between renewals unless configured otherwise.
pub const DEFAULT_LEASE_SECS: u64 = 300;

/// Who is asking. Built by the kernel from the verified caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    /// For an attempt token, the agent it acts as.
    pub principal: Principal,
    /// The account a claim is made for: the agent's owner. Recorded on
    /// the claim and its event; nothing else reads it.
    pub account: Option<Principal>,
    /// The runner session the request comes through.
    pub via: Option<Id>,
    /// The epoch of the attempt token the request came with, when that
    /// token is for this task. A token for another task acts as its agent
    /// and is `None` here.
    pub attempt: Option<u64>,
    /// The task's owner, or `manage` on its channel.
    pub manages: bool,
}

/// The assignee agent's limits and how many claims it holds now.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentCtx {
    pub limits: Limits,
    pub live_claims: u32,
    /// The slots of the live sessions that run it ([`crate::capacity`]).
    pub capacity: u32,
    /// The version of its declaration in force, and its digest, which a
    /// claim records.
    pub version: Option<(u64, String)>,
}

impl AgentCtx {
    /// Whether it holds as many claims as it may.
    pub fn is_full(&self) -> bool {
        crate::capacity::is_busy(self.live_claims, self.capacity, self.limits.concurrent)
    }
}

/// What a rule needs besides the task, loaded in the same transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct Ctx {
    /// The database's clock.
    pub now: Timestamp,
    /// `None` when the board itself acts: a clock firing.
    pub by: Option<Actor>,
    /// The channel's settings, inherited down the tree.
    pub channel: ChannelSettings,
    /// The assignee's, when it is an agent.
    pub agent: Option<AgentCtx>,
    pub lease_secs: u64,
    /// Whether every need (the new ones, for [`Command::SetNeeds`]) is
    /// completed.
    pub needs_done: bool,
    /// For a claim of an open task: whether the agent has an offer it can
    /// see and may read the channel. The route feature decides; the rule
    /// only reads the answer.
    pub offered: bool,
    /// Why the policies do not let the agent in question take the task,
    /// for a claim, a renewal and the start clock; `None` when they do,
    /// or when no agent is in question. The server asks them.
    pub refused: Option<String>,
}

impl Ctx {
    pub fn new(now: Timestamp, by: Option<Actor>) -> Self {
        Self {
            now,
            by,
            channel: ChannelSettings::default(),
            agent: None,
            lease_secs: DEFAULT_LEASE_SECS,
            needs_done: true,
            offered: false,
            refused: None,
        }
    }
}

/// A change to a task. Whether the agent an `assign` names may take the
/// task is asked of the policies, before [`apply`].
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// The actor claims it for itself (an agent, through `via`, or a person).
    Claim {
        /// What will run it, as far as the claimer knows.
        ran: Option<Ran>,
    },
    Renew {
        /// What this attempt has spent in total.
        spent_usd: Option<f64>,
        /// What this attempt says runs it; an absent half is left as it was.
        harness: Option<String>,
        model: Option<String>,
    },
    Complete {
        text: String,
        data: Option<Value>,
        check: Option<CheckResult>,
    },
    Fail {
        text: String,
        retry: bool,
        kind: Option<FailKind>,
    },
    Release {
        reason: Option<String>,
    },
    Pass {
        reason: String,
    },
    Block {
        hold: Hold,
    },
    Unblock {
        text: Option<String>,
    },
    /// A person grants what an `approval` hold asks, and unblocks.
    Approve,
    Assign {
        to: AssignTo,
        reason: Option<String>,
    },
    SetNeeds {
        needs: Vec<Id>,
    },
    Preempt {
        reason: String,
    },
    Cancel {
        reason: Option<String>,
    },
    Reopen {
        reason: Option<String>,
    },
    /// The agent that completed or failed it changes its result.
    Amend {
        text: String,
        data: Option<Value>,
    },
    /// Nobody allowed claimed it: blocked, back with its author. Only the
    /// board sends it (the route feature's clock, or its scorer saying no
    /// agent here does this).
    Return {
        reason: String,
    },
    /// A need was completed: the `needs` clock is due now. Sent by the
    /// kernel to each dependent, in its own channel's transaction.
    NeedDone,
    /// A clock is due. See [`fire`].
    Fire(stafet_proto::DueKind),
}

/// An event to append, in the same transaction as the task.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskEvent {
    pub kind: EventKind,
    pub data: TaskEventData,
}

/// What a command did. `events` may be empty: a clock that was moved.
#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub task: Task,
    pub events: Vec<TaskEvent>,
}

/// Why a command was refused. Nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: ErrorCode,
    pub message: String,
}

impl Refusal {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    fn stale() -> Self {
        Self::new(
            ErrorCode::StaleClaim,
            "this attempt's claim has ended; its token no longer changes the task",
        )
    }
    fn state(t: &Task, what: &str) -> Self {
        Self::new(
            ErrorCode::WrongState,
            format!("cannot {what} a task that is {}", t.state.as_str()),
        )
    }
    fn forbidden(what: &str) -> Self {
        Self::new(ErrorCode::Forbidden, what)
    }
}

impl From<Refusal> for ApiError {
    fn from(r: Refusal) -> Self {
        ApiError::new(r.code, r.message)
    }
}

/// Whether an attempt token of `epoch` is the live claim on `task`: the
/// task is claimed at that epoch and its lease has not run out. This one
/// check is the fence.
pub fn is_live(task: &Task, epoch: u64, now: Timestamp) -> bool {
    task.state == TaskState::Claimed
        && task.epoch == epoch
        && task
            .holder
            .as_ref()
            .is_some_and(|h| h.epoch == epoch && h.lease_until.is_none_or(|l| now < l))
}

/// Whether `who` may write in task `t`'s thread whatever its grants on
/// the channel: it holds the live claim, or it ended the task's last
/// attempt and so may correct or explain its result.
pub fn may_write_in_thread(t: &Task, who: &Principal, now: Timestamp) -> bool {
    let holds = t.state == TaskState::Claimed
        && t.holder
            .as_ref()
            .is_some_and(|h| h.agent == *who && h.lease_until.is_none_or(|l| now < l));
    holds || t.outcome.as_ref().is_some_and(|o| o.by == *who)
}

/// Longest harness or model name kept.
pub const MAX_RAN_CHARS: usize = 100;

/// What a claimer says runs it, checked. `None` when it says nothing.
pub fn ran(harness: Option<String>, model: Option<String>) -> Result<Option<Ran>, Refusal> {
    let harness = ran_name("harness", harness)?;
    let model = ran_name("model", model)?;
    Ok((harness.is_some() || model.is_some()).then(|| Ran {
        reported: model.is_some(),
        harness,
        model,
    }))
}

/// These names are shown in lists and logs, so they are one short line.
fn ran_name(what: &str, name: Option<String>) -> Result<Option<String>, Refusal> {
    let Some(n) = name else { return Ok(None) };
    let n = n.trim();
    if n.is_empty() || n.chars().count() > MAX_RAN_CHARS || n.chars().any(char::is_control) {
        return Err(Refusal::new(
            ErrorCode::Invalid,
            format!("{what} is a name of 1 to {MAX_RAN_CHARS} characters on one line"),
        ));
    }
    Ok(Some(n.to_owned()))
}

/// Applies `cmd` to `task`. Refused commands change nothing.
pub fn apply(task: &Task, cmd: Command, ctx: &Ctx) -> Result<Transition, Refusal> {
    if let Some(by) = &ctx.by
        && let Some(epoch) = by.attempt
        && !(is_live(task, epoch, ctx.now)
            && task
                .holder
                .as_ref()
                .is_some_and(|h| h.agent == by.principal))
    {
        return Err(Refusal::stale());
    }
    let fired = matches!(cmd, Command::Fire(_));
    let mut next = task.clone();
    let mut events = Vec::new();
    rules::run(&mut next, cmd, ctx, &mut events)?;
    // `next_due` keeps a start or needs clock already set. A clock that
    // fired, or a new state or assignee, starts them again.
    if fired || next.state != task.state || next.assignee != task.assignee {
        next.due = None;
    }
    next.due = next_due(&next, ctx);
    if next != *task {
        next.updated_at = ctx.now;
    }
    Ok(Transition { task: next, events })
}

/// A new task, as the kernel has resolved it.
#[derive(Debug, Clone, PartialEq)]
pub struct NewTask {
    pub id: Id,
    pub channel: ChannelPath,
    pub title: String,
    /// The root message's text.
    pub text: String,
    pub owner: Principal,
    /// From [`origin_of`]; the board's, never the client's.
    pub origin: Option<Principal>,
    /// `agent:open` when the request named nobody.
    pub assignee: Principal,
    pub needs: Vec<Id>,
    pub deadline: Option<Timestamp>,
    pub max_attempts: Option<u32>,
    pub budget_usd: Option<f64>,
    pub check: Option<Check>,
}

/// Makes a task: `ready`, or `waiting` until its needs are completed.
pub fn create(new: NewTask, ctx: &Ctx) -> Result<Transition, Refusal> {
    let invalid = |m: &str| Refusal::new(ErrorCode::Invalid, m);
    let max_attempts = new.max_attempts.unwrap_or(Task::DEFAULT_MAX_ATTEMPTS);
    if max_attempts == 0 {
        return Err(invalid("max_attempts is at least 1"));
    }
    if new.budget_usd.is_some_and(|b| !(b.is_finite() && b >= 0.0)) {
        return Err(invalid("budget_usd is a number of dollars, 0 or more"));
    }
    if new.needs.contains(&new.id) {
        return Err(invalid("a task cannot need itself"));
    }
    if !(new.assignee.is_agent() || new.assignee.is_user()) {
        return Err(invalid("a task is for an agent or a person"));
    }
    let state = if ctx.needs_done {
        TaskState::Ready
    } else {
        TaskState::Waiting
    };
    let mut task = Task {
        id: new.id,
        channel: new.channel,
        title: new.title,
        text: new.text,
        state,
        assigned_by: new.owner.clone(),
        owner: new.owner,
        origin: new.origin,
        assignee: new.assignee,
        holder: None,
        epoch: 0,
        attempts: 0,
        max_attempts,
        tried: vec![],
        needs: new.needs,
        deadline: new.deadline,
        due: None,
        check: new.check,
        budget_usd: new.budget_usd,
        spent_usd: 0.0,
        hold: None,
        approvals: Vec::new(),
        outcome: None,
        created_at: ctx.now,
        updated_at: ctx.now,
        revision: 1,
    };
    task.due = next_due(&task, ctx);
    let events = vec![event(&task, EventKind::TaskCreated)];
    Ok(Transition { task, events })
}

/// An event's data, from the task after the change.
fn event(t: &Task, kind: EventKind) -> TaskEvent {
    TaskEvent {
        kind,
        data: TaskEventData {
            state: t.state,
            assignee: t.assignee.clone(),
            epoch: t.epoch,
            reason: None,
            outcome: None,
            hold: t.hold.clone(),
            ended: None,
            clock: None,
            account: None,
            ran: None,
            revision: t.revision,
        },
    }
}

/// Ends the live claim, if any, and says why.
fn end_claim(t: &mut Task, why: ClaimEnd) -> Option<ClaimEnd> {
    t.holder.take().map(|_| why)
}

#[cfg(test)]
mod tests;
