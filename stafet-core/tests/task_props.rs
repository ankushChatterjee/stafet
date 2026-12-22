//! Random command sequences against the task state machine. Each step picks
//! a command, who sends it (the live holder, a stale token, the assignee,
//! a manager, a stranger, or the board), and how much time passes, then
//! checks the invariants of `docs/04_tasks.md` hold.

use proptest::prelude::*;
use stafet_core::{
    Actor, AgentCtx, Command, Ctx, NewTask, Transition, apply, create, task::DEFAULT_LEASE_SECS,
};
use stafet_proto::{
    ClaimEnd, DueKind, ErrorCode, Hold, HoldKind, Id, IdKind, Limits, Principal, Task, TaskState,
    Timestamp,
    api::tasks::{AssignTo, CheckResult},
};

fn p(s: &str) -> Principal {
    s.parse().unwrap()
}

/// One step, as raw numbers interpreted against the current task.
#[derive(Debug, Clone)]
struct Step {
    cmd: u8,
    who: u8,
    dt: u32,
    bits: u16,
}

fn step() -> impl Strategy<Value = Step> {
    (0u8..17, 0u8..6, 0u32..400, any::<u16>()).prop_map(|(cmd, who, dt, bits)| Step {
        cmd,
        who,
        dt,
        bits,
    })
}

#[derive(Debug, Clone)]
struct Start {
    to_agent: bool,
    needs_done: bool,
    max_attempts: u32,
    budget: bool,
}

fn start() -> impl Strategy<Value = Start> {
    (any::<bool>(), any::<bool>(), 1u32..4, any::<bool>()).prop_map(
        |(to_agent, needs_done, max_attempts, budget)| Start {
            to_agent,
            needs_done,
            max_attempts,
            budget,
        },
    )
}

const FIXER: &str = "agent:web/fixer";

fn t0() -> Timestamp {
    "2026-12-17T08:00:00Z".parse().unwrap()
}

fn ctx(now: Timestamp, by: Option<Actor>, bits: u16) -> Ctx {
    Ctx {
        now,
        by,
        channel: stafet_proto::api::log::ChannelSettings {
            person: (bits & 1 == 0).then(|| p("user:oncall")),
            start_deadline: 120,
            ..Default::default()
        },
        agent: Some(AgentCtx {
            limits: Limits {
                concurrent: Some(1 + u32::from(bits >> 1 & 1)),
                attempt: (bits >> 2 & 1 == 0).then_some(200),
                budget_usd: None,
            },
            // Busy one time in eight.
            live_claims: if bits >> 3 & 7 == 0 { 2 } else { 0 },
            capacity: 0,
            version: None,
        }),
        lease_secs: DEFAULT_LEASE_SECS,
        needs_done: bits >> 5 & 1 == 0,
        offered: bits >> 6 & 1 == 0,
        // Refused one time in four.
        refused: (bits >> 7 & 3 == 0).then(|| "forbidden by pol_x".to_string()),
    }
}

/// Who sends a step, and whether their token (if any) is stale.
fn actor(t: &Task, who: u8, bits: u16, issued: &[u64]) -> Option<Actor> {
    let live_agent = t
        .holder
        .as_ref()
        .map_or(t.assignee.clone(), |h| h.agent.clone());
    let a = |principal: Principal, attempt, manages| Actor {
        principal,
        account: Some(p("user:ada")),
        via: Some(Id::new(IdKind::Session)),
        attempt,
        manages,
    };
    match who {
        // The holder with its token; with no claim, the assignee.
        0 if t.holder.is_none() => Some(a(live_agent, None, false)),
        0 => Some(a(live_agent, Some(t.epoch), false)),
        1 => {
            // An older token, or one from the future: never the current claim.
            let old = issued.iter().copied().rfind(|e| *e != t.epoch);
            let e = old.unwrap_or(t.epoch + 1 + u64::from(bits % 3));
            Some(a(live_agent, Some(e), false))
        }
        2 => Some(a(t.assignee.clone(), None, false)),
        3 => Some(a(p("user:ada"), None, true)),
        4 => Some(a(p("user:mallory"), None, false)),
        _ => None,
    }
}

fn command(t: &Task, n: u8, bits: u16) -> Command {
    let text = || "x".to_string();
    match n {
        0 => Command::Claim { ran: None },
        1 => Command::Renew {
            spent_usd: Some(f64::from(bits % 8) / 2.0),
            harness: None,
            model: None,
        },
        2 => Command::Complete {
            text: text(),
            data: None,
            check: (bits & 1 == 0).then_some(CheckResult {
                exit: i32::from(bits >> 1 & 1),
            }),
        },
        3 => Command::Fail {
            text: text(),
            retry: bits & 1 == 0,
            kind: None,
        },
        4 => Command::Release { reason: None },
        5 => Command::Pass { reason: text() },
        6 => Command::Block {
            hold: Hold {
                request: None,
                kind: HoldKind::Question,
                text: text(),
            },
        },
        7 => Command::Unblock { text: None },
        8 => Command::Assign {
            to: match bits % 4 {
                0 => AssignTo::Person,
                1 => AssignTo::Principal(Principal::open()),
                2 => AssignTo::Principal(p("user:bob")),
                _ => AssignTo::Principal(p(FIXER)),
            },
            reason: None,
        },
        9 => Command::SetNeeds {
            needs: (0..bits % 3).map(|_| Id::new(IdKind::Message)).collect(),
        },
        10 => Command::Preempt { reason: text() },
        11 => Command::Cancel { reason: None },
        12 => Command::Reopen { reason: None },
        13 => Command::NeedDone,
        // The clock that is due, or another one.
        14 => Command::Fire(t.due.map_or(DueKind::Lease, |d| d.kind)),
        15 => Command::Amend {
            text: text(),
            data: None,
        },
        _ => Command::Fire(DueKind::ALL[usize::from(bits) % DueKind::ALL.len()]),
    }
}

fn first(s: &Start) -> Task {
    let mut c = ctx(t0(), None, 0);
    c.needs_done = s.needs_done;
    create(
        NewTask {
            id: Id::new(IdKind::Message),
            channel: "web".parse().unwrap(),
            title: "t".into(),
            text: "t".into(),
            owner: p("user:ada"),
            origin: Some(p("user:ada")),
            assignee: p(if s.to_agent { FIXER } else { "user:bob" }),
            needs: vec![],
            deadline: Some(t0().plus_secs(3000)),
            max_attempts: Some(s.max_attempts),
            budget_usd: s.budget.then_some(2.0),
            check: None,
        },
        &c,
    )
    .unwrap()
    .task
}

/// Whether a token of `epoch` may act: written here, apart from
/// `is_live`, so the check does not trust the code it checks.
fn token_live(t: &Task, epoch: u64, now: Timestamp) -> bool {
    t.state == TaskState::Claimed
        && t.epoch == epoch
        && t.holder.as_ref().is_some_and(|h| match h.lease_until {
            Some(l) => now < l,
            None => true,
        })
}

fn check_invariants(old: &Task, new: &Task, cmd: &Command, now: Timestamp, issued: &[u64]) {
    assert!(new.epoch >= old.epoch, "epoch went down");
    assert!(new.attempts <= new.max_attempts, "attempts over the max");
    assert_eq!(
        new.state == TaskState::Claimed,
        new.holder.is_some(),
        "holder without a claim"
    );
    if let Some(h) = &new.holder {
        assert_eq!(h.epoch, new.epoch, "holder's epoch is not the task's");
    }
    let live = issued.iter().filter(|e| token_live(new, **e, now)).count();
    assert!(live <= 1, "{live} live holders");
    assert!(
        new.assignee.is_agent() || new.assignee.is_user(),
        "assignee {} is neither agent nor person",
        new.assignee
    );
    if new.state == TaskState::Ready && new.assignee.is_named_agent() {
        assert!(new.due.is_some(), "a ready task for an agent has no clock");
    }
    if new.state == TaskState::Claimed && new.assignee.is_agent() {
        assert!(new.due.is_some(), "an agent's claim has no clock");
    }
    if old.state.is_terminal() && new.state != old.state {
        assert!(
            matches!(cmd, Command::Reopen { .. }),
            "left {:?} by {cmd:?}",
            old.state
        );
    }
    if new.state == TaskState::Blocked {
        assert!(new.hold.is_some(), "blocked with no hold");
    }
    if matches!(cmd, Command::Amend { .. }) {
        // An amendment changes the result and nothing else.
        let (mut a, mut b) = (old.clone(), new.clone());
        a.outcome = None;
        b.outcome = None;
        b.updated_at = a.updated_at;
        assert_eq!(a, b, "an amendment changed more than the result");
        let (o, n) = (old.outcome.as_ref().unwrap(), new.outcome.as_ref().unwrap());
        assert_eq!((&o.by, o.state, o.epoch), (&n.by, n.state, n.epoch));
    }
}

/// What a step did while the policies refused the agent: nothing gives it
/// a claim, and a renewal takes away the one it has, without costing the
/// task an attempt or losing it.
fn check_refused(old: &Task, tr: &Transition, cmd: &Command) {
    let new = &tr.task;
    let held = |t: &Task| t.holder.as_ref().is_some_and(|h| h.agent.is_agent());
    if matches!(cmd, Command::Claim { .. }) {
        assert!(!held(new), "a refused agent claimed it");
    }
    if matches!(cmd, Command::Renew { .. }) && held(old) {
        assert!(!held(new), "a refused agent's renewal kept the claim");
        let ended: Vec<_> = tr.events.iter().filter_map(|e| e.data.ended).collect();
        match new.hold.as_ref().map(|h| h.kind) {
            // Over budget too: a person clears that, so it wins.
            Some(HoldKind::Budget) => assert_eq!(ended, [ClaimEnd::Blocked]),
            hold => {
                assert_eq!(ended, [ClaimEnd::Refused]);
                assert_eq!(new.attempts + 1, old.attempts, "the attempt was counted");
                assert_eq!(new.tried, old.tried, "it did not pass it");
                if old.assignee.is_open() {
                    assert_eq!((new.state, hold), (TaskState::Ready, None));
                } else {
                    // Not ready for the same agent again: that would loop.
                    assert_eq!(hold, Some(HoldKind::Returned));
                    assert!(new.assignee.is_open());
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn random_sequences_keep_the_invariants(s in start(), steps in prop::collection::vec(step(), 1..80)) {
        let mut t = first(&s);
        let mut now = t0();
        let mut issued: Vec<u64> = vec![];
        for st in steps {
            now = now.plus_secs(u64::from(st.dt));
            let by = actor(&t, st.who, st.bits, &issued);
            let stale = by
                .as_ref()
                .and_then(|a| a.attempt)
                .is_some_and(|e| !token_live(&t, e, now));
            let cmd = command(&t, st.cmd, st.bits);
            let c = ctx(now, by, st.bits);
            match apply(&t, cmd.clone(), &c) {
                Ok(tr) => {
                    prop_assert!(!stale, "a stale token changed the task with {cmd:?}");
                    if matches!(cmd, Command::Claim { .. }) {
                        issued.push(tr.task.epoch);
                    }
                    check_invariants(&t, &tr.task, &cmd, now, &issued);
                    if c.refused.is_some() {
                        check_refused(&t, &tr, &cmd);
                    }
                    t = tr.task;
                }
                Err(r) => {
                    if stale {
                        prop_assert_eq!(r.code, ErrorCode::StaleClaim);
                    }
                }
            }
        }
    }

    /// Every epoch a claim issues is new, so a token can never come back to life.
    #[test]
    fn claims_issue_increasing_epochs(s in start(), steps in prop::collection::vec(step(), 1..80)) {
        let mut t = first(&s);
        let mut now = t0();
        let mut last = 0;
        for st in steps {
            now = now.plus_secs(u64::from(st.dt));
            let by = actor(&t, st.who, st.bits, &[]);
            let cmd = command(&t, st.cmd, st.bits);
            if let Ok(tr) = apply(&t, cmd.clone(), &ctx(now, by, st.bits)) {
                if matches!(cmd, Command::Claim { .. }) {
                    prop_assert!(tr.task.epoch > last);
                    last = tr.task.epoch;
                }
                t = tr.task;
            }
        }
    }
}
