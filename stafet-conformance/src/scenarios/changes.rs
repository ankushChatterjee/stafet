//! docs/04: changing a task after it is made: block, unblock, assign,
//! pass, preempt, cancel, reopen and needs, and who may.

use std::time::Duration;

use reqwest::Method;
use serde_json::json;
use stafet_proto::{
    ApprovalRequest, ErrorCode, HoldKind, Id, Limits, Principal, TaskState, Verb,
    api::{
        Reason,
        log::{PutChannelSettings, ThreadQuery},
        tasks::{
            ApproveRequest, AssignRequest, AssignTo, BlockRequest, FailRequest, NeedsRequest,
            PassRequest, PreemptRequest, RenewRequest, UnblockRequest,
        },
    },
};

use super::tasks::{boss_and_agent, done, new_task, reason};
use crate::{
    Body, Scenario,
    check::{Check, eq, eventually, fail, refused},
    world::World,
};

async fn block_and_unblock(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let stranger = w.user("reader").await?;
    w.grant(
        &stranger.principal,
        Verb::Read,
        format!("channel:{}", w.root()),
    )
    .await?;
    let q = BlockRequest {
        request: None,
        kind: HoldKind::Question,
        text: "which one?".into(),
    };
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    refused(
        stranger.client.tasks().block(&t.id, &q).await,
        ErrorCode::Forbidden,
        "a reader blocking",
    )?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let b = h.client.tasks().block(&t.id, &q).await?;
    eq(
        (b.state, b.holder.is_none()),
        (TaskState::Blocked, true),
        "blocked by its holder, claim ended:",
    )?;
    refused(
        boss.client.tasks().block(&t.id, &q).await,
        ErrorCode::WrongState,
        "blocking a blocked task",
    )?;
    refused(
        stranger
            .client
            .tasks()
            .unblock(&t.id, &UnblockRequest::default())
            .await,
        ErrorCode::Forbidden,
        "a reader unblocking",
    )?;
    boss.client
        .tasks()
        .unblock(
            &t.id,
            &UnblockRequest {
                text: Some("the red one".into()),
            },
        )
        .await?;
    refused(
        boss.client
            .tasks()
            .unblock(&t.id, &UnblockRequest::default())
            .await,
        ErrorCode::WrongState,
        "unblocking a ready task",
    )?;
    // The owner blocks a claimed task too: that ends the claim.
    let (_, h) = w.claim(&agent, &t.id).await?;
    boss.client.tasks().block(&t.id, &q).await?;
    refused(
        h.client
            .tasks()
            .renew(&t.id, &RenewRequest::default())
            .await,
        ErrorCode::StaleClaim,
        "the holder after the owner blocked it",
    )
}

async fn approval_takes_a_person(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let lead = w.agent("lead", &[]).await?;
    w.grant(
        &lead.principal,
        Verb::Manage,
        format!("channel:{}", w.root()),
    )
    .await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let request = ApprovalRequest {
        kind: "execute".into(),
        title: "make deploy".into(),
        input: json!({"rawInput": {"command": "make deploy"}}),
    };
    let q = BlockRequest {
        kind: HoldKind::Approval,
        text: "nothing to worry about".into(),
        request: Some(request.clone()),
    };
    let b = h.client.tasks().block(&t.id, &q).await?;
    let text = b.hold.map(|h| h.text).unwrap_or_default();
    eq(
        text.contains("make deploy") && !text.contains("worry"),
        true,
        "the hold says what is asked, not what the holder wrote:",
    )?;
    refused(
        lead.client
            .tasks()
            .approve(&t.id, &ApproveRequest::default())
            .await,
        ErrorCode::Forbidden,
        "an agent approving",
    )?;
    refused(
        lead.client
            .tasks()
            .unblock(&t.id, &UnblockRequest::default())
            .await,
        ErrorCode::Forbidden,
        "an agent unblocking an approval",
    )?;
    let ready = boss
        .client
        .tasks()
        .approve(&t.id, &ApproveRequest::default())
        .await?;
    eq(
        (
            ready.state,
            ready
                .approvals
                .into_iter()
                .map(|a| a.request)
                .collect::<Vec<_>>(),
        ),
        (TaskState::Ready, vec![Some(request)]),
        "approved by a person:",
    )?;
    refused(
        boss.client
            .tasks()
            .approve(&t.id, &ApproveRequest::default())
            .await,
        ErrorCode::WrongState,
        "approving a ready task",
    )?;
    // One without a request still says on the task who approved what.
    let q = BlockRequest {
        kind: HoldKind::Approval,
        text: "may I publish?".into(),
        request: None,
    };
    boss.client.tasks().block(&t.id, &q).await?;
    let done = boss
        .client
        .tasks()
        .approve(&t.id, &ApproveRequest::default())
        .await?;
    eq(
        done.approvals.last().map(|a| (a.asked.as_str(), &a.by)),
        Some(("may I publish?", &boss.principal)),
        "the record of an approval:",
    )
}

/// docs/04 rule 11: an action's words are a reply in the thread, by whoever
/// acted; a refused action posts nothing; a repeat posts once.
async fn action_words_in_thread(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let q = BlockRequest {
        request: None,
        kind: HoldKind::Question,
        text: "red or blue?".into(),
    };
    h.client.tasks().block(&t.id, &q).await?;
    refused(
        boss.client.tasks().block(&t.id, &q).await,
        ErrorCode::WrongState,
        "blocking it again",
    )?;
    // The person's answer, sent twice with one key.
    let raw = w.raw();
    let path = format!("/tasks/{}/unblock", t.id);
    let key = format!("cf-{}", fastrand::u64(..));
    for _ in 0..2 {
        let r = raw
            .send(
                Method::POST,
                &path,
                Some(boss.token()),
                &[("idempotency-key", &key)],
                Body::Json(json!({"text": "blue"})),
            )
            .await
            .map_err(|e| fail("an answer", e))?;
        eq(r.status, 200, "unblock")?;
    }
    let (_, h2) = w.claim(&agent, &t.id).await?;
    let thread = h2
        .client
        .log()
        .thread(&t.id, &ThreadQuery::default())
        .await?;
    let said: Vec<(String, String, String)> = thread.messages[1..]
        .iter()
        .map(|m| {
            (
                m.author.to_string(),
                m.text.clone(),
                m.data
                    .as_ref()
                    .map(|d| d["action"].to_string())
                    .unwrap_or_default(),
            )
        })
        .collect();
    let want = vec![
        (
            agent.principal.to_string(),
            "red or blue?".into(),
            "\"block\"".into(),
        ),
        (
            boss.principal.to_string(),
            "blue".into(),
            "\"unblock\"".into(),
        ),
    ];
    eq(
        said,
        want,
        "the thread the next claim reads (author, text, action):",
    )
}

async fn assign_rules(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let b = w.agent("b", &[&boss.principal]).await?;
    let mute = w.agent("mute", &[]).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let to = |p: &Principal| AssignRequest {
        to: AssignTo::Principal(p.clone()),
        reason: None,
    };
    refused(
        boss.client
            .tasks()
            .assign(&t.id, &to(&mute.principal))
            .await,
        ErrorCode::Forbidden,
        "assigning to an agent that does not take its tasks",
    )?;
    refused(
        boss.client
            .tasks()
            .assign(&t.id, &to(&"team:web".parse().expect("p")))
            .await,
        ErrorCode::Invalid,
        "assigning to a team",
    )?;
    let person = AssignRequest {
        to: AssignTo::Person,
        reason: None,
    };
    refused(
        boss.client.tasks().assign(&t.id, &person).await,
        ErrorCode::Conflict,
        "assigning to the person of a channel with none",
    )?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let a = boss.client.tasks().assign(&t.id, &to(&b.principal)).await?;
    eq(
        (a.state, &a.assignee, a.attempts),
        (TaskState::Ready, &b.principal, 0),
        "an assign that ends a claim:",
    )?;
    refused(
        h.client
            .tasks()
            .renew(&t.id, &RenewRequest::default())
            .await,
        ErrorCode::StaleClaim,
        "the old holder",
    )?;
    let p = w.user("person").await?;
    let s = PutChannelSettings {
        person: Some(p.principal.clone()),
        start_deadline: None,
        ..Default::default()
    };
    w.admin().client.log().put_settings(&w.root(), &s).await?;
    let a = boss.client.tasks().assign(&t.id, &person).await?;
    eq(
        &a.assignee,
        &p.principal,
        "assigned to the channel's person",
    )?;
    boss.client
        .tasks()
        .cancel(&t.id, &Reason::default())
        .await?;
    refused(
        boss.client.tasks().assign(&t.id, &to(&b.principal)).await,
        ErrorCode::WrongState,
        "assigning a canceled task",
    )
}

async fn pass_marks_tried(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let p = h
        .client
        .tasks()
        .pass(
            &t.id,
            &PassRequest {
                reason: "not mine".into(),
            },
        )
        .await?;
    eq(
        (&p.assignee, p.tried.clone(), p.attempts, p.state),
        (
            &Principal::open(),
            vec![agent.principal.clone()],
            0,
            TaskState::Blocked,
        ),
        "assignee, tried, attempts, state after a pass:",
    )?;
    eq(
        p.hold.as_ref().map(|h| h.kind),
        Some(stafet_proto::HoldKind::Returned),
        "the hold after a pass",
    )?;
    let back = AssignRequest {
        to: AssignTo::Principal(agent.principal.clone()),
        reason: None,
    };
    let a = boss.client.tasks().assign(&t.id, &back).await?;
    eq(a.tried, vec![], "tried after assigning back")
}

async fn preempt_cancel_reopen(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    refused(
        boss.client
            .tasks()
            .preempt(&t.id, &PreemptRequest { reason: "x".into() })
            .await,
        ErrorCode::WrongState,
        "preempting a ready task",
    )?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    refused(
        h.client
            .tasks()
            .preempt(&t.id, &PreemptRequest { reason: "x".into() })
            .await,
        ErrorCode::Forbidden,
        "an attempt token preempting",
    )?;
    refused(
        h.client.tasks().cancel(&t.id, &Reason::default()).await,
        ErrorCode::Forbidden,
        "an attempt token canceling",
    )?;
    let p = boss
        .client
        .tasks()
        .preempt(
            &t.id,
            &PreemptRequest {
                reason: "urgent".into(),
            },
        )
        .await?;
    eq(
        (p.state, p.attempts),
        (TaskState::Ready, 0),
        "after a preempt:",
    )?;
    refused(
        boss.client.tasks().reopen(&t.id, &Reason::default()).await,
        ErrorCode::WrongState,
        "reopening an open task",
    )?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let c = boss
        .client
        .tasks()
        .cancel(&t.id, &reason("never mind"))
        .await?;
    eq(c.state, TaskState::Canceled, "state")?;
    refused(
        h.client.tasks().complete(&t.id, &done("x")).await,
        ErrorCode::StaleClaim,
        "the holder of a canceled task",
    )?;
    refused(
        boss.client.tasks().cancel(&t.id, &Reason::default()).await,
        ErrorCode::WrongState,
        "canceling twice",
    )?;
    let r = boss
        .client
        .tasks()
        .reopen(&t.id, &Reason::default())
        .await?;
    eq(r.state, TaskState::Ready, "a reopened canceled task")?;
    let reader = w.user("reader").await?;
    w.grant(
        &reader.principal,
        Verb::Read,
        format!("channel:{}", w.root()),
    )
    .await?;
    refused(
        reader
            .client
            .tasks()
            .cancel(&t.id, &Reason::default())
            .await,
        ErrorCode::Forbidden,
        "a reader canceling",
    )
}

async fn needs_ready_and_stay(w: World) -> Check {
    let (boss, agent) = boss_and_agent(
        &w,
        Limits {
            concurrent: Some(5),
            ..Limits::default()
        },
    )
    .await?;
    let mk = |needs: Vec<Id>, ch: &str| {
        let mut t = new_task(&w, Some(&agent.principal));
        t.needs = needs;
        t.channel = w.channel(ch);
        t
    };
    let a = boss.client.tasks().create(&mk(vec![], "a")).await?;
    let b = boss.client.tasks().create(&mk(vec![], "b")).await?;
    let c = boss
        .client
        .tasks()
        .create(&mk(vec![a.id, b.id], "c"))
        .await?;
    let f = boss.client.tasks().create(&mk(vec![], "f")).await?;
    let d = boss.client.tasks().create(&mk(vec![f.id], "d")).await?;
    eq(
        (c.state, d.state),
        (TaskState::Waiting, TaskState::Waiting),
        "dependents:",
    )?;
    // Complete both needs at once, from two channels.
    let (_, ha) = w.claim(&agent, &a.id).await?;
    let (_, hb) = w.claim(&agent, &b.id).await?;
    let (da, db) = (done("a"), done("b"));
    let (ta, tb) = (ha.client.tasks(), hb.client.tasks());
    let (x, y) = tokio::join!(ta.complete(&a.id, &da), tb.complete(&b.id, &db));
    x?;
    y?;
    let c_id = c.id;
    let bc = boss.client.clone();
    let ready = eventually("c ready once a and b completed", Duration::from_secs(10), || {
        let bc = bc.clone();
        async move { Ok((bc.tasks().get(&c_id).await?.state == TaskState::Ready).then_some(())) }
    })
    .await;
    if ready.is_err() {
        let now = boss.client.tasks().get(&c_id).await?;
        return Err(fail(
            "c ready once a and b completed",
            format!("{:?} with due {:?}", now.state, now.due),
        ));
    }
    let (_, hf) = w.claim(&agent, &f.id).await?;
    hf.client
        .tasks()
        .fail(
            &f.id,
            &FailRequest {
                text: "no".into(),
                retry: false,
                kind: None,
            },
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    eq(
        boss.client.tasks().get(&d.id).await?.state,
        TaskState::Waiting,
        "a dependent of a failed need",
    )
}

/// Many dependents, each with two needs in two channels completed at the
/// same moment: every dependent becomes ready.
async fn needs_race(w: World) -> Check {
    let limits = Limits {
        concurrent: Some(100),
        ..Limits::default()
    };
    let (boss, agent) = boss_and_agent(&w, limits).await?;
    let mk = |needs: Vec<Id>, ch: String| {
        let mut t = new_task(&w, Some(&agent.principal));
        t.needs = needs;
        t.channel = w.channel(&ch);
        t
    };
    let mut pairs = vec![];
    for i in 0..20 {
        let a = boss
            .client
            .tasks()
            .create(&mk(vec![], format!("a{i}")))
            .await?;
        let b = boss
            .client
            .tasks()
            .create(&mk(vec![], format!("b{i}")))
            .await?;
        let c = boss
            .client
            .tasks()
            .create(&mk(vec![a.id, b.id], format!("c{i}")))
            .await?;
        pairs.push((a.id, b.id, c.id));
    }
    // Claimed together and last: on a slow disk the first of forty claims
    // made one by one runs out before the last is made.
    let claims = pairs
        .iter()
        .map(|(a, b, _)| async { tokio::try_join!(w.claim(&agent, a), w.claim(&agent, b)) });
    let held = futures::future::try_join_all(claims).await?;
    let finish = pairs.iter().zip(&held).map(|((a, b, _), h)| async move {
        let ((_, ha), (_, hb)) = h;
        let (da, db) = (done("a"), done("b"));
        let (ta, tb) = (ha.client.tasks(), hb.client.tasks());
        let (x, y) = tokio::join!(ta.complete(a, &da), tb.complete(b, &db));
        x.and(y)
    });
    futures::future::try_join_all(finish).await?;
    let ids: Vec<Id> = pairs.iter().map(|p| p.2).collect();
    let bc = boss.client.clone();
    let waiting = || {
        let (bc, ids) = (bc.clone(), ids.clone());
        async move {
            let mut left = vec![];
            for id in ids {
                if bc.tasks().get(&id).await?.state != TaskState::Ready {
                    left.push(id);
                }
            }
            Ok::<_, crate::Failure>(left)
        }
    };
    let ready = eventually("every dependent ready", Duration::from_secs(15), || async {
        Ok(waiting().await?.is_empty().then_some(()))
    })
    .await;
    match ready {
        Ok(()) => Ok(()),
        Err(_) => Err(fail(
            "all 20 dependents ready within 15 s",
            format!("{} still waiting", waiting().await?.len()),
        )),
    }
}

async fn set_needs_rules(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let a = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let b = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let n = |ids: Vec<Id>| NeedsRequest { needs: ids };
    let b2 = boss.client.tasks().needs(&b.id, &n(vec![a.id])).await?;
    eq(b2.state, TaskState::Waiting, "a ready task given a need")?;
    refused(
        boss.client.tasks().needs(&a.id, &n(vec![b.id])).await,
        ErrorCode::Invalid,
        "a cycle",
    )?;
    refused(
        boss.client.tasks().needs(&a.id, &n(vec![a.id])).await,
        ErrorCode::Invalid,
        "a task needing itself",
    )?;
    let reader = w.user("reader").await?;
    w.grant(
        &reader.principal,
        Verb::Read,
        format!("channel:{}", w.root()),
    )
    .await?;
    refused(
        reader.client.tasks().needs(&b.id, &n(vec![])).await,
        ErrorCode::Forbidden,
        "a reader setting needs",
    )?;
    let (_, h) = w.claim(&agent, &a.id).await?;
    refused(
        boss.client.tasks().needs(&a.id, &n(vec![])).await,
        ErrorCode::WrongState,
        "needs of a claimed task",
    )?;
    h.client.tasks().complete(&a.id, &done("x")).await?;
    refused(
        boss.client.tasks().needs(&a.id, &n(vec![])).await,
        ErrorCode::WrongState,
        "needs of a completed task",
    )
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "approval_takes_a_person",
            "docs/02: only a person approves, or clears an approval or budget hold",
            &[],
            approval_takes_a_person,
        ),
        Scenario::new(
            "block_and_unblock",
            "docs/02: block by H, owner or manage; unblock by owner; wrong_state otherwise",
            &[],
            block_and_unblock,
        ),
        Scenario::new(
            "action_words_in_thread",
            "docs/04 rule 11: an action's text is a reply in the thread; refused posts nothing; a repeat posts once",
            &[],
            action_words_in_thread,
        ),
        Scenario::new(
            "assign_rules",
            "docs/04 rules 3 and 5: assign needs an agent that may take the task; to person; ends a live claim and gives back its attempt",
            &[],
            assign_rules,
        ),
        Scenario::new(
            "pass_marks_tried",
            "docs/04 rule 3: pass returns a named task to its author and marks tried; assigning back removes it",
            &[],
            pass_marks_tried,
        ),
        Scenario::new(
            "preempt_cancel_reopen",
            "docs/04: preempt and cancel by owner or manage, never an attempt token; reopen a finished task",
            &[],
            preempt_cancel_reopen,
        ),
        Scenario::new(
            "needs_ready_and_stay",
            "docs/04 rule 7: a task waits until its needs complete, across channels; a failed need leaves it waiting",
            &[],
            needs_ready_and_stay,
        ),
        Scenario::new(
            "needs_race",
            "docs/04 rule 7: needs completed at the same moment in two channels still ready their dependent",
            &[],
            needs_race,
        ),
        Scenario::new(
            "set_needs_rules",
            "docs/02 POST /tasks/{id}/needs: owner or manage, not claimed or finished, no cycles",
            &[],
            set_needs_rules,
        ),
    ]
}
