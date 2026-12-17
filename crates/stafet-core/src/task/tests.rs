use stafet_proto::{
    ClaimEnd, DueKind, ErrorCode, EventKind, HoldKind, Id, IdKind, Limits, Principal, TaskState,
    Timestamp, api::tasks::AssignTo,
};

use super::*;

fn p(s: &str) -> Principal {
    s.parse().unwrap()
}

fn t0() -> Timestamp {
    "2026-12-17T08:00:00Z".parse().unwrap()
}

fn agent_ctx(concurrent: u32, live: u32) -> AgentCtx {
    AgentCtx {
        limits: Limits {
            concurrent,
            ..Limits::default()
        },
        live_claims: live,
    }
}

fn ctx(now: Timestamp, by: Option<Actor>) -> Ctx {
    Ctx {
        agent: Some(agent_ctx(1, 0)),
        ..Ctx::new(now, by)
    }
}

fn actor(who: &str, attempt: Option<u64>, manages: bool) -> Option<Actor> {
    Some(Actor {
        principal: p(who),
        via: Some(p("runner:mbp")),
        attempt,
        manages,
    })
}

fn spec(assignee: &str, needs: Vec<Id>) -> NewTask {
    NewTask {
        id: Id::new(IdKind::Message),
        channel: "web".parse().unwrap(),
        title: "fix it".into(),
        owner: p("user:ada"),
        assignee: p(assignee),
        needs,
        deadline: None,
        max_attempts: None,
        budget_usd: None,
        check: None,
    }
}

fn new_task(assignee: &str) -> Task {
    let c = ctx(t0(), actor("user:ada", None, true));
    create(spec(assignee, vec![]), &c).unwrap().task
}

fn claim(t: &Task, who: &str) -> Task {
    apply(t, Command::Claim, &ctx(t0(), actor(who, None, false)))
        .unwrap()
        .task
}

fn claimed(assignee: &str) -> Task {
    claim(&new_task(assignee), assignee)
}

fn done(check: Option<i32>) -> Command {
    Command::Complete {
        text: "done".into(),
        data: None,
        check: check.map(|exit| stafet_proto::api::tasks::CheckResult { exit }),
    }
}

#[test]
fn a_new_task_is_ready_with_a_start_clock() {
    let t = new_task("agent:web/fixer");
    assert_eq!(t.state, TaskState::Ready);
    let due = t.due.unwrap();
    assert_eq!((due.kind, due.at), (DueKind::Start, t0().plus_secs(120)));
}

#[test]
fn claiming_raises_the_epoch_and_counts_an_attempt() {
    let t = claimed("agent:web/fixer");
    assert_eq!((t.state, t.epoch, t.attempts), (TaskState::Claimed, 1, 1));
    let h = t.holder.as_ref().unwrap();
    assert_eq!(h.lease_until, Some(t0().plus_secs(300)));
    assert_eq!(t.due.unwrap().kind, DueKind::Lease);
}

#[test]
fn only_the_assignee_claims() {
    let t = new_task("agent:web/fixer");
    let r = apply(
        &t,
        Command::Claim,
        &ctx(t0(), actor("agent:other", None, true)),
    );
    assert_eq!(r.unwrap_err().code, ErrorCode::Forbidden);
}

#[test]
fn a_busy_agent_cannot_claim() {
    let t = new_task("agent:web/fixer");
    let mut c = ctx(t0(), actor("agent:web/fixer", None, false));
    c.agent = Some(agent_ctx(2, 2));
    assert_eq!(
        apply(&t, Command::Claim, &c).unwrap_err().code,
        ErrorCode::Busy
    );
}

#[test]
fn a_stale_token_is_refused_even_after_a_new_claim() {
    let t = claimed("agent:web/fixer");
    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let released = apply(&t, Command::Release { reason: None }, &by)
        .unwrap()
        .task;
    let again = claim(&released, "agent:web/fixer");
    assert_eq!(again.epoch, 2);
    assert_eq!(
        apply(&again, done(None), &by).unwrap_err().code,
        ErrorCode::StaleClaim
    );
}

#[test]
fn a_lease_that_ran_out_fences_the_holder() {
    let t = claimed("agent:web/fixer");
    let late = ctx(
        t0().plus_secs(301),
        actor("agent:web/fixer", Some(1), false),
    );
    let r = apply(&t, Command::Renew { spent_usd: None }, &late);
    assert_eq!(r.unwrap_err().code, ErrorCode::StaleClaim);
    let fired = fire(&t, DueKind::Lease, &ctx(t0().plus_secs(301), None)).unwrap();
    assert_eq!(fired.task.state, TaskState::Ready);
    let e = &fired.events[0];
    assert_eq!(e.kind, EventKind::TaskExpired);
    assert_eq!(
        (e.data.ended, e.data.clock),
        (Some(ClaimEnd::Expired), Some(DueKind::Lease))
    );
}

#[test]
fn a_clock_not_yet_due_does_not_fire() {
    let t = claimed("agent:web/fixer");
    let r = fire(&t, DueKind::Lease, &ctx(t0().plus_secs(10), None));
    assert_eq!(r.unwrap_err().code, ErrorCode::Conflict);
}

#[test]
fn attempts_run_out_into_a_hold() {
    let mut t = new_task("agent:web/fixer");
    for i in 1..=3 {
        t = claim(&t, "agent:web/fixer");
        let fail = Command::Fail {
            text: "boom".into(),
            retry: true,
            kind: None,
        };
        t = apply(
            &t,
            fail,
            &ctx(t0(), actor("agent:web/fixer", Some(i), false)),
        )
        .unwrap()
        .task;
    }
    assert_eq!(t.state, TaskState::Blocked);
    assert_eq!(t.hold.as_ref().unwrap().kind, HoldKind::Attempts);
    let boss = ctx(t0(), actor("user:ada", None, true));
    let un = apply(&t, Command::Unblock { text: None }, &boss)
        .unwrap()
        .task;
    assert_eq!((un.state, un.attempts), (TaskState::Ready, 0));
}

#[test]
fn pass_goes_to_the_inbox_then_the_person() {
    let t = claimed("agent:web/fixer");
    let pass = || Command::Pass {
        reason: "not mine".into(),
    };
    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let passed = apply(&t, pass(), &by).unwrap().task;
    assert!(passed.assignee.is_inbox());
    assert_eq!(passed.tried, [p("agent:web/fixer")]);
    assert_eq!(passed.attempts, 0);
    let inbox = claim(&passed, "agent:inbox");
    let mut c = ctx(t0(), actor("agent:inbox", Some(2), false));
    c.channel.person = Some(p("user:oncall"));
    let to_person = apply(&inbox, pass(), &c).unwrap().task;
    assert_eq!(to_person.assignee, p("user:oncall"));
    assert_eq!(to_person.due, None, "a person has no start clock");
    c.channel.person = None;
    let held = apply(&inbox, pass(), &c).unwrap().task;
    assert_eq!(held.state, TaskState::Blocked);
    assert_eq!(held.hold.unwrap().kind, HoldKind::Question);
}

#[test]
fn the_start_clock_moves_a_task_on_unless_the_agent_is_busy() {
    let t = new_task("agent:web/fixer");
    let at = t0().plus_secs(120);
    let mut c = ctx(at, None);
    c.agent = Some(agent_ctx(1, 1));
    let busy = fire(&t, DueKind::Start, &c).unwrap();
    assert!(busy.events.is_empty());
    assert_eq!(busy.task.assignee, p("agent:web/fixer"));
    assert_eq!(busy.task.due.unwrap().at, at.plus_secs(120));
    c.agent = Some(agent_ctx(1, 0));
    let moved = fire(&t, DueKind::Start, &c).unwrap().task;
    assert!(moved.assignee.is_inbox());
    assert_eq!(moved.tried, [p("agent:web/fixer")]);
}

#[test]
fn a_person_completes_without_claiming() {
    let t = new_task("user:bob");
    assert_eq!(t.due, None);
    let by = ctx(t0(), actor("user:bob", None, false));
    let finished = apply(&t, done(None), &by).unwrap().task;
    assert_eq!(finished.state, TaskState::Completed);
    assert_eq!(finished.outcome.unwrap().by, p("user:bob"));
}

#[test]
fn a_check_needs_a_runner_and_exit_zero() {
    let mut t = new_task("agent:web/fixer");
    t.check = Some(stafet_proto::Check {
        command: vec!["make".into(), "test".into()],
    });
    let t = claim(&t, "agent:web/fixer");
    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    assert!(apply(&t, done(None), &by).is_err());
    assert!(apply(&t, done(Some(1)), &by).is_err());
    assert!(apply(&t, done(Some(0)), &by).is_ok());
    let mut direct = t.clone();
    if let Some(h) = direct.holder.as_mut() {
        h.via = None;
    }
    assert!(apply(&direct, done(Some(0)), &by).is_err());
}

#[test]
fn budget_overrun_blocks_on_renewal() {
    let mut t = new_task("agent:web/fixer");
    t.budget_usd = Some(1.0);
    let t = claim(&t, "agent:web/fixer");
    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let renew = |s: f64| Command::Renew { spent_usd: Some(s) };
    let ok = apply(&t, renew(0.5), &by).unwrap().task;
    assert_eq!(ok.state, TaskState::Claimed);
    let over = apply(&ok, renew(1.5), &by).unwrap().task;
    assert_eq!(over.state, TaskState::Blocked);
    assert_eq!(over.hold.unwrap().kind, HoldKind::Budget);
    assert!((over.spent_usd - 1.5).abs() < 1e-9);
}

#[test]
fn needs_wait_then_ready_through_the_clock() {
    let mut c = ctx(t0(), actor("user:ada", None, true));
    c.needs_done = false;
    let t = create(spec("agent:web/fixer", vec![Id::new(IdKind::Message)]), &c)
        .unwrap()
        .task;
    assert_eq!((t.state, t.due), (TaskState::Waiting, None));
    let marked = apply(&t, Command::NeedDone, &ctx(t0(), None)).unwrap().task;
    assert_eq!(marked.due.unwrap().kind, DueKind::Needs);
    let ready = fire(&marked, DueKind::Needs, &ctx(t0(), None))
        .unwrap()
        .task;
    assert_eq!(ready.state, TaskState::Ready);
    assert_eq!(ready.due.unwrap().kind, DueKind::Start);
}

#[test]
fn the_deadline_blocks_and_a_passed_one_is_dropped_on_unblock() {
    let mut t = claimed("agent:web/fixer");
    t.deadline = Some(t0().plus_secs(60));
    t.due = next_due(&t, &ctx(t0(), None));
    assert_eq!(t.due.unwrap().kind, DueKind::Deadline);
    let late = t0().plus_secs(60);
    let blocked = fire(&t, DueKind::Deadline, &ctx(late, None)).unwrap().task;
    assert_eq!(blocked.state, TaskState::Blocked);
    assert!(blocked.holder.is_none());
    let boss = ctx(late, actor("user:ada", None, true));
    let un = apply(&blocked, Command::Unblock { text: None }, &boss)
        .unwrap()
        .task;
    assert_eq!((un.state, un.deadline), (TaskState::Ready, None));
}

#[test]
fn assigning_ends_a_claim_and_clears_tried() {
    let mut t = claimed("agent:web/fixer");
    t.tried = vec![p("agent:web/other")];
    let to = |s: &str| Command::Assign {
        to: AssignTo::Principal(p(s)),
        reason: None,
    };
    let a = apply(
        &t,
        to("agent:web/other"),
        &ctx(t0(), actor("user:ada", None, true)),
    )
    .unwrap();
    assert_eq!(a.task.state, TaskState::Ready);
    assert!(a.task.tried.is_empty());
    assert_eq!(a.events[0].data.ended, Some(ClaimEnd::Preempted));
    let holder = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let r = apply(&t, to("agent:x"), &holder);
    assert_eq!(r.unwrap_err().code, ErrorCode::Forbidden);
}

#[test]
fn terminal_states_leave_only_by_reopen() {
    let boss = ctx(t0(), actor("user:ada", None, true));
    let t = apply(
        &new_task("agent:x"),
        Command::Cancel { reason: None },
        &boss,
    )
    .unwrap()
    .task;
    assert!(apply(&t, Command::Unblock { text: None }, &boss).is_err());
    assert!(apply(&t, Command::Cancel { reason: None }, &boss).is_err());
    let back = apply(&t, Command::Reopen { reason: None }, &boss)
        .unwrap()
        .task;
    assert_eq!(back.state, TaskState::Ready);
}
