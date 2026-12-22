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
            concurrent: Some(concurrent),
            ..Limits::default()
        },
        live_claims: live,
        ..AgentCtx::default()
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
        account: Some(p("user:ada")),
        via: Some(Id::new(IdKind::Session)),
        attempt,
        manages,
    })
}

fn spec(assignee: &str, needs: Vec<Id>) -> NewTask {
    NewTask {
        id: Id::new(IdKind::Message),
        channel: "web".parse().unwrap(),
        title: "fix it".into(),
        text: "fix it".into(),
        owner: p("user:ada"),
        origin: Some(p("user:ada")),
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
    apply(
        t,
        Command::Claim { ran: None },
        &ctx(t0(), actor(who, None, false)),
    )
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
        Command::Claim { ran: None },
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
        apply(&t, Command::Claim { ran: None }, &c)
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
}

#[test]
fn a_claim_stops_at_the_slots_of_the_live_sessions_or_the_cap() {
    let t = new_task("agent:web/fixer");
    let try_claim = |capacity: u32, cap: Option<u32>, live: u32| {
        let mut c = ctx(t0(), actor("agent:web/fixer", None, false));
        c.agent = Some(AgentCtx {
            limits: Limits {
                concurrent: cap,
                ..Limits::default()
            },
            live_claims: live,
            capacity,
            version: None,
        });
        apply(&t, Command::Claim { ran: None }, &c).map(|_| ())
    };
    assert!(try_claim(3, None, 2).is_ok());
    assert_eq!(try_claim(3, None, 3).unwrap_err().code, ErrorCode::Busy);
    assert_eq!(try_claim(3, Some(1), 1).unwrap_err().code, ErrorCode::Busy);
    assert!(try_claim(3, Some(9), 2).is_ok());
    // No live session: its cap, or one claim.
    assert!(try_claim(0, Some(2), 1).is_ok());
    assert_eq!(try_claim(0, None, 1).unwrap_err().code, ErrorCode::Busy);
}

#[test]
fn a_claim_records_the_version_and_digest_it_started_with() {
    let t = new_task("agent:web/fixer");
    let mut c = ctx(t0(), actor("agent:web/fixer", None, false));
    c.agent = Some(AgentCtx {
        version: Some((4, "sha256:ab".into())),
        capacity: 1,
        ..AgentCtx::default()
    });
    let h = apply(&t, Command::Claim { ran: None }, &c)
        .unwrap()
        .task
        .holder
        .unwrap();
    assert_eq!(
        (h.version, h.digest.as_deref()),
        (Some(4), Some("sha256:ab"))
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
    let r = apply(
        &t,
        Command::Renew {
            spent_usd: None,
            harness: None,
            model: None,
        },
        &late,
    );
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
fn a_named_agent_that_passes_returns_the_task_to_its_author() {
    let t = claimed("agent:web/fixer");
    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let pass = Command::Pass {
        reason: "not mine".into(),
    };
    let tr = apply(&t, pass, &by).unwrap();
    let back = tr.task;
    assert_eq!(back.state, TaskState::Blocked);
    assert_eq!(back.hold.as_ref().unwrap().kind, HoldKind::Returned);
    assert!(back.assignee.is_open(), "it is offered again if unblocked");
    assert_eq!(back.tried, [p("agent:web/fixer")]);
    assert_eq!(back.attempts, 0);
    let kinds: Vec<_> = tr.events.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [EventKind::TaskPassed, EventKind::TaskReturned]);
    let boss = ctx(t0(), actor("user:ada", None, true));
    let again = apply(&back, Command::Unblock { text: None }, &boss)
        .unwrap()
        .task;
    assert_eq!((again.state, again.revision), (TaskState::Ready, 2));
    assert_eq!(
        again.tried,
        [p("agent:web/fixer")],
        "a return keeps who tried"
    );
}

fn offered(who: &str) -> Ctx {
    let mut c = ctx(t0(), actor(who, None, false));
    c.offered = true;
    c
}

#[test]
fn an_open_task_is_claimed_only_with_an_offer() {
    let t = new_task("agent:open");
    assert_eq!(
        t.due, None,
        "the route feature's clock, not the start clock"
    );
    let none = apply(
        &t,
        Command::Claim { ran: None },
        &ctx(t0(), actor("agent:web/fixer", None, false)),
    );
    assert_eq!(none.unwrap_err().code, ErrorCode::Forbidden);
    let person = apply(&t, Command::Claim { ran: None }, &offered("user:bob"));
    assert_eq!(person.unwrap_err().code, ErrorCode::Forbidden);
    let won = apply(
        &t,
        Command::Claim { ran: None },
        &offered("agent:web/fixer"),
    )
    .unwrap()
    .task;
    assert_eq!(won.state, TaskState::Claimed);
    assert_eq!(won.holder.as_ref().unwrap().agent, p("agent:web/fixer"));
    assert!(won.assignee.is_open());
}

#[test]
fn passing_an_open_task_keeps_the_others_offers() {
    let t = new_task("agent:open");
    let held = apply(
        &t,
        Command::Claim { ran: None },
        &offered("agent:web/fixer"),
    )
    .unwrap()
    .task;
    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let passed = apply(
        &held,
        Command::Pass {
            reason: "not mine".into(),
        },
        &by,
    )
    .unwrap()
    .task;
    assert_eq!(passed.state, TaskState::Ready);
    assert!(passed.assignee.is_open());
    assert_eq!(passed.tried, [p("agent:web/fixer")]);
    let again = apply(
        &passed,
        Command::Claim { ran: None },
        &offered("agent:web/fixer"),
    );
    assert_eq!(again.unwrap_err().code, ErrorCode::Forbidden, "it tried it");
    assert!(
        apply(
            &passed,
            Command::Claim { ran: None },
            &offered("agent:web/tester")
        )
        .is_ok()
    );
}

#[test]
fn only_the_board_returns_a_ready_task() {
    let t = new_task("agent:open");
    let ret = Command::Return {
        reason: "no agent here does this".into(),
    };
    let boss = ctx(t0(), actor("user:ada", None, true));
    assert_eq!(
        apply(&t, ret.clone(), &boss).unwrap_err().code,
        ErrorCode::Forbidden
    );
    let back = apply(&t, ret.clone(), &ctx(t0(), None)).unwrap();
    assert_eq!(back.task.hold.unwrap().kind, HoldKind::Returned);
    assert_eq!(back.events[0].kind, EventKind::TaskReturned);
    let held = apply(
        &t,
        Command::Claim { ran: None },
        &offered("agent:web/fixer"),
    )
    .unwrap()
    .task;
    assert_eq!(
        apply(&held, ret, &ctx(t0(), None)).unwrap_err().code,
        ErrorCode::WrongState
    );
}

#[test]
fn the_start_clock_returns_a_named_task_unless_the_agent_is_busy() {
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
    assert_eq!(moved.state, TaskState::Blocked);
    assert_eq!(moved.hold.unwrap().kind, HoldKind::Returned);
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
    let renew = |s: f64| Command::Renew {
        spent_usd: Some(s),
        harness: None,
        model: None,
    };
    let ok = apply(&t, renew(0.5), &by).unwrap().task;
    assert_eq!(ok.state, TaskState::Claimed);
    let over = apply(&ok, renew(1.5), &by).unwrap().task;
    assert_eq!(over.state, TaskState::Blocked);
    assert_eq!(over.hold.unwrap().kind, HoldKind::Budget);
    assert!((over.spent_usd - 1.5).abs() < 1e-9);
}

fn refused(c: Ctx) -> Ctx {
    Ctx {
        refused: Some("forbidden by pol_x".into()),
        ..c
    }
}

const RENEW: Command = Command::Renew {
    spent_usd: None,
    harness: None,
    model: None,
};

#[test]
fn a_renewal_the_policies_refuse_ends_the_claim() {
    // Named for the agent: nobody else can take it, so its author decides.
    let t = claimed("agent:web/fixer");
    let by = refused(ctx(t0(), actor("agent:web/fixer", Some(1), false)));
    let tr = apply(&t, RENEW, &by).unwrap();
    let why = "agent:web/fixer may no longer take it: forbidden by pol_x";
    assert_eq!(tr.task.state, TaskState::Blocked);
    let hold = tr.task.hold.as_ref().unwrap();
    assert_eq!((hold.kind, hold.text.as_str()), (HoldKind::Returned, why));
    assert_eq!((tr.task.attempts, &tr.task.holder), (0, &None));
    let kinds: Vec<_> = tr.events.iter().map(|e| (e.kind, e.data.ended)).collect();
    assert_eq!(
        kinds,
        [
            (EventKind::TaskReleased, Some(ClaimEnd::Refused)),
            (EventKind::TaskReturned, None)
        ]
    );
    assert_eq!(tr.events[0].data.reason.as_deref(), Some(why));

    // Open: ready for whoever else may take it.
    let mut c = ctx(t0(), actor("agent:web/fixer", None, false));
    c.offered = true;
    let open = apply(&new_task("agent:open"), Command::Claim { ran: None }, &c)
        .unwrap()
        .task;
    let tr = apply(&open, RENEW, &by).unwrap();
    assert_eq!((tr.task.state, tr.task.attempts), (TaskState::Ready, 0));
    assert!(tr.task.tried.is_empty());
    assert_eq!(tr.events.len(), 1);
}

#[test]
fn an_agent_the_policies_refuse_claims_nothing_even_named() {
    let c = refused(ctx(t0(), actor("agent:web/fixer", None, false)));
    let r = apply(
        &new_task("agent:web/fixer"),
        Command::Claim { ran: None },
        &c,
    )
    .unwrap_err();
    assert_eq!(r.code, ErrorCode::Forbidden);
    assert!(r.message.contains("forbidden by pol_x"), "{}", r.message);
}

#[test]
fn a_task_for_an_agent_that_may_not_take_it_goes_back_saying_why() {
    let t = new_task("agent:web/fixer");
    let later = t0().plus_secs(120);
    // Busy as well: waiting for it to be free would not help.
    let mut c = refused(ctx(later, None));
    c.agent = Some(agent_ctx(1, 1));
    let t = fire(&t, DueKind::Start, &c).unwrap().task;
    assert_eq!(
        t.hold.unwrap().text,
        "agent:web/fixer may not take it: forbidden by pol_x"
    );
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

fn says(t: &Task, harness: Option<&str>, model: Option<&str>) -> Result<Transition, Refusal> {
    let by = ctx(t0(), actor("agent:web/fixer", Some(t.epoch), false));
    let cmd = Command::Renew {
        spent_usd: None,
        harness: harness.map(str::to_owned),
        model: model.map(str::to_owned),
    };
    apply(t, cmd, &by)
}

#[test]
fn what_runs_an_attempt_is_told_once_and_kept_with_the_outcome() {
    let declared = Ran {
        harness: Some("claude-code".into()),
        model: Some("sonnet".into()),
        reported: false,
    };
    let c = ctx(t0(), actor("agent:web/fixer", None, false));
    let cmd = Command::Claim {
        ran: Some(declared.clone()),
    };
    let r = apply(&new_task("agent:web/fixer"), cmd, &c).unwrap();
    assert_eq!(r.events[0].data.ran, Some(declared));

    // The attempt says another model runs: the harness stays as it was.
    let r = says(&r.task, None, Some("haiku")).unwrap();
    let real = Ran {
        harness: Some("claude-code".into()),
        model: Some("haiku".into()),
        reported: true,
    };
    assert_eq!(r.events.len(), 1);
    assert_eq!(r.events[0].kind, EventKind::TaskRunning);
    assert_eq!(r.events[0].data.ran, Some(real.clone()));
    assert!(
        says(&r.task, None, Some("haiku"))
            .unwrap()
            .events
            .is_empty()
    );
    assert!(says(&r.task, None, None).unwrap().events.is_empty());

    let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
    let t = apply(&r.task, done(None), &by).unwrap().task;
    assert_eq!(t.outcome.unwrap().ran, Some(real));
}

#[test]
fn naming_the_harness_alone_does_not_vouch_for_the_model() {
    let mut t = claimed("agent:web/fixer");
    t.holder.as_mut().unwrap().ran = Some(Ran {
        harness: None,
        model: Some("sonnet".into()),
        reported: false,
    });
    let t = says(&t, Some("claude-code"), None).unwrap().task;
    let ran = t.holder.unwrap().ran.unwrap();
    assert_eq!(
        (ran.model.as_deref(), ran.reported),
        (Some("sonnet"), false)
    );
}

#[test]
fn a_harness_or_model_is_one_short_line() {
    let t = claimed("agent:web/fixer");
    for bad in ["", "  ", "a\nb", &"x".repeat(MAX_RAN_CHARS + 1)] {
        let e = says(&t, None, Some(bad)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Invalid, "{bad:?}");
        assert_eq!(
            ran(Some(bad.into()), None).unwrap_err().code,
            ErrorCode::Invalid
        );
    }
    assert_eq!(ran(None, None).unwrap(), None);
}

fn completed_by_fixer() -> Task {
    let t = claimed("agent:web/fixer");
    let by = ctx(t0(), actor("agent:web/fixer", Some(t.epoch), false));
    apply(&t, done(None), &by).unwrap().task
}

fn amend(text: &str) -> Command {
    Command::Amend {
        text: text.into(),
        data: None,
    }
}

#[test]
fn only_the_one_that_completed_a_task_amends_its_result() {
    let t = completed_by_fixer();
    let later: Timestamp = "2026-12-17T09:00:00Z".parse().unwrap();
    let fixer = ctx(later, actor("agent:web/fixer", None, false));
    let a = apply(&t, amend("done, at 12 units"), &fixer).unwrap();
    let o = a.task.outcome.as_ref().unwrap();
    assert_eq!(
        (o.text.as_str(), o.amended),
        ("done, at 12 units", Some(later))
    );
    assert_eq!(
        a.task.state,
        TaskState::Completed,
        "amending changes no state"
    );
    assert_eq!(a.events.len(), 1);
    assert_eq!(a.events[0].kind, EventKind::TaskAmended);
    assert_eq!(
        a.events[0].data.outcome.as_ref().unwrap().text,
        "done, at 12 units"
    );

    // The owner manages the task, but the result is the agent's to correct.
    let owner = ctx(later, actor("user:ada", None, true));
    let r = apply(&t, amend("no"), &owner).unwrap_err();
    assert_eq!(r.code, ErrorCode::Forbidden);
    let other = ctx(later, actor("agent:web/other", None, false));
    assert_eq!(
        apply(&t, amend("no"), &other).unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        apply(&t, amend("  "), &fixer).unwrap_err().code,
        ErrorCode::Invalid
    );
}

#[test]
fn a_task_still_open_has_no_result_to_amend() {
    let t = claimed("agent:web/fixer");
    let fixer = ctx(t0(), actor("agent:web/fixer", None, false));
    assert_eq!(
        apply(&t, amend("x"), &fixer).unwrap_err().code,
        ErrorCode::WrongState
    );
}

#[test]
fn the_holder_and_the_one_that_finished_write_in_the_thread() {
    let fixer = p("agent:web/fixer");
    let other = p("agent:web/other");
    let open = new_task("agent:web/fixer");
    assert!(!may_write_in_thread(&open, &fixer, t0()));
    let held = claim(&open, "agent:web/fixer");
    assert!(may_write_in_thread(&held, &fixer, t0()));
    assert!(!may_write_in_thread(&held, &other, t0()));
    let lease = held.holder.as_ref().unwrap().lease_until.unwrap();
    assert!(
        !may_write_in_thread(&held, &fixer, lease),
        "a claim whose lease ran out holds nothing"
    );
    let finished = completed_by_fixer();
    assert!(may_write_in_thread(&finished, &fixer, t0()));
    assert!(!may_write_in_thread(&finished, &other, t0()));
}

#[test]
fn approval_and_budget_holds_take_a_person() {
    for kind in [HoldKind::Approval, HoldKind::Budget] {
        let t = claimed("agent:web/fixer");
        let block = Command::Block {
            hold: stafet_proto::Hold {
                request: None,
                kind,
                text: "may I?".into(),
            },
        };
        let by = ctx(t0(), actor("agent:web/fixer", Some(1), false));
        let t = apply(&t, block, &by).unwrap().task;
        let agent = ctx(t0(), actor("agent:web/boss", None, true));
        let refused = apply(&t, Command::Unblock { text: None }, &agent).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Forbidden, "{kind:?}");
        let person = ctx(t0(), actor("user:ada", None, true));
        apply(&t, Command::Unblock { text: None }, &person).unwrap();
    }
}
