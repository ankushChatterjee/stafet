//! docs/04 Clocks, set short through the public API: a channel's
//! start_deadline, an agent's limits.attempt, a task's deadline, and the
//! server's lease where it is short enough to wait out.

use std::time::Duration;

use serde_json::Value;
use stafet_client::Client;
use stafet_proto::{
    ChannelPath, Cursor, DueKind, ErrorCode, EventKind, HoldKind, Id, Limits, Principal, Task,
    TaskState, Verb,
    api::{
        Reason,
        log::{EventsQuery, PutChannelSettings},
        tasks::{ClaimRequest, PassRequest, RenewRequest, UnblockRequest},
    },
};

use super::tasks::{boss_and_agent, new_task};
use crate::{
    Need, Scenario,
    check::{Check, ensure, eq, eventually, refused},
    world::World,
};

/// How long a clock may take past its time: a default server sweeps every
/// few seconds.
const SLACK: Duration = Duration::from_secs(20);

async fn start_within(w: &World, c: &ChannelPath, secs: u64) -> Check {
    let s = PutChannelSettings {
        person: None,
        start_deadline: Some(secs),
    };
    w.admin().client.log().put_settings(c, &s).await?;
    Ok(())
}

/// Waits for task `id` to satisfy `f`.
async fn until(c: &Client, id: Id, what: &str, f: impl Fn(&Task) -> bool) -> Check<Task> {
    let f = &f;
    eventually(what, SLACK, || {
        let c = c.clone();
        async move {
            let t = c.tasks().get(&id).await?;
            Ok(f(&t).then_some(t))
        }
    })
    .await
}

/// The data of task `id`'s `task.expired` events.
async fn expired(w: &World, c: &ChannelPath, id: Id) -> Check<Vec<Value>> {
    let q = EventsQuery {
        cursor: Some(Cursor::START),
        under: Some(c.clone()),
        kinds: Some("task.expired".into()),
        ..EventsQuery::default()
    };
    let page = w.admin().client.events().poll(&q).await?;
    Ok(page
        .events
        .into_iter()
        .filter(|e| e.kind == EventKind::TaskExpired && e.subject == id.to_string())
        .map(|e| e.data)
        .collect())
}

async fn start_clock(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    start_within(&w, &w.root(), 1).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    ensure(
        t.due.is_some_and(|d| d.kind == DueKind::Start),
        "a start clock",
        t.due,
    )?;
    let after = until(&boss.client, t.id, "the start clock to send it on", |t| {
        t.assignee != agent.principal
    })
    .await?;
    eq(
        after.tried,
        vec![agent.principal.clone()],
        "tried after the start clock",
    )?;
    // A helper may take it from the inbox at once: the event says what the
    // clock did.
    let ev = eventually("a task.expired event", SLACK, || async {
        Ok(expired(&w, &t.channel, t.id).await?.into_iter().next())
    })
    .await?;
    eq(ev["clock"].as_str(), Some("start"), "the event's clock")?;
    eq(
        ev["assignee"].as_str().map(str::to_owned),
        Some(Principal::inbox().to_string()),
        "the event's assignee",
    )
}

async fn busy_is_not_absent(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    start_within(&w, &w.root(), 1).await?;
    let first = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, holder) = w.claim(&agent, &first.id).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    // The first claim stays live while the second's start clock comes due.
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        holder
            .client
            .tasks()
            .renew(&first.id, &RenewRequest::default())
            .await?;
    }
    let now = boss.client.tasks().get(&t.id).await?;
    eq(
        (&now.assignee, now.state),
        (&agent.principal, TaskState::Ready),
        "a busy agent's task after its start clock:",
    )
}

async fn lease_expiry(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let after = until(&boss.client, t.id, "the lease to run out", |t| {
        t.state != TaskState::Claimed
    })
    .await?;
    eq(
        (after.state, after.attempts),
        (TaskState::Ready, 1),
        "after the lease ran out:",
    )?;
    refused(
        h.client
            .tasks()
            .renew(&t.id, &RenewRequest::default())
            .await,
        ErrorCode::StaleClaim,
        "a renewal after the lease ran out",
    )?;
    let ev = expired(&w, &t.channel, t.id).await?;
    ensure(
        ev.iter()
            .any(|e| e["clock"] == "lease" && e["ended"] == "expired"),
        "a task.expired with clock lease and the claim ended expired",
        ev,
    )
}

async fn renew_keeps_it(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let lease = Duration::from_secs(w.lease_secs());
    let end = tokio::time::Instant::now() + lease * 3;
    while tokio::time::Instant::now() < end {
        tokio::time::sleep(lease / 3).await;
        h.client
            .tasks()
            .renew(&t.id, &RenewRequest::default())
            .await?;
    }
    let now = boss.client.tasks().get(&t.id).await?;
    eq(
        now.state,
        TaskState::Claimed,
        "a claim renewed through three leases",
    )
}

async fn attempt_limit(w: World) -> Check {
    let limits = Limits {
        attempt: Some(1),
        ..Limits::default()
    };
    let (boss, agent) = boss_and_agent(&w, limits).await?;
    let mut nt = new_task(&w, Some(&agent.principal));
    nt.max_attempts = Some(1);
    let t = boss.client.tasks().create(&nt).await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    // Renewing does not stretch an attempt.
    let renewing = async {
        for _ in 0..80 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let r = h
                .client
                .tasks()
                .renew(&t.id, &RenewRequest::default())
                .await;
            if r.is_err() {
                return;
            }
        }
    };
    let ended = until(
        &boss.client,
        t.id,
        "the attempt limit to end the claim",
        |t| t.state != TaskState::Claimed,
    );
    let (after, ()) = tokio::join!(ended, renewing);
    let after = after?;
    eq(
        after.state,
        TaskState::Blocked,
        "state when the last attempt ran out",
    )?;
    eq(after.hold.map(|h| h.kind), Some(HoldKind::Attempts), "hold")?;
    let ev = expired(&w, &t.channel, t.id).await?;
    ensure(
        ev.iter()
            .any(|e| e["clock"] == "attempt" && e["reason"] == "timeout"),
        "a task.expired with clock attempt and reason timeout",
        ev,
    )
}

async fn deadline_blocks(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let mut nt = new_task(&w, Some(&agent.principal));
    nt.deadline = Some(w.now().await?.plus_secs(2));
    let t = boss.client.tasks().create(&nt).await?;
    let (_, h) = w.claim(&agent, &t.id).await?;
    let after = until(&boss.client, t.id, "the deadline to block it", |t| {
        t.state == TaskState::Blocked
    })
    .await?;
    eq(after.hold.map(|h| h.kind), Some(HoldKind::Deadline), "hold")?;
    refused(
        h.client
            .tasks()
            .renew(&t.id, &RenewRequest::default())
            .await,
        ErrorCode::StaleClaim,
        "the holder after its deadline",
    )?;
    let u = boss
        .client
        .tasks()
        .unblock(&t.id, &UnblockRequest::default())
        .await?;
    eq(
        (u.state, u.deadline),
        (TaskState::Ready, None),
        "unblock drops a deadline that passed:",
    )
}

async fn deadline_blocks_ready(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let mut nt = new_task(&w, Some(&agent.principal));
    nt.deadline = Some(w.now().await?.plus_secs(1));
    let t = boss.client.tasks().create(&nt).await?;
    until(
        &boss.client,
        t.id,
        "the deadline to block a ready task",
        |t| t.state == TaskState::Blocked,
    )
    .await?;
    let req = ClaimRequest {
        id: Some(t.id),
        ..ClaimRequest::default()
    };
    let r = agent.client.tasks().claim(&req).await?;
    eq(
        r.task.map(|t| t.id),
        None,
        "a claim of a task its deadline blocked",
    )
}

/// The inbox's own pass, as `agent:inbox` makes it: to the channel's
/// person, or blocked with a question when there is none.
pub(super) async fn inbox_pass(w: World) -> Check {
    let boss = w.user("boss").await?;
    w.grant(
        &boss.principal,
        Verb::Manage,
        format!("channel:{}", w.root()),
    )
    .await?;
    let inbox = w.key_for(&Principal::inbox()).await?;
    let with_person = w.channel("with-person");
    let person = w.user("person").await?;
    let s = PutChannelSettings {
        person: Some(person.principal.clone()),
        start_deadline: None,
    };
    w.admin()
        .client
        .log()
        .put_settings(&with_person, &s)
        .await?;
    let pass = PassRequest {
        reason: "nobody fits".into(),
    };
    for (channel, want) in [
        (with_person, Some(&person.principal)),
        (w.channel("alone"), None),
    ] {
        let mut nt = new_task(&w, None);
        nt.channel = channel;
        let t = boss.client.tasks().create(&nt).await?;
        let (_, h) = w.claim(&inbox, &t.id).await?;
        let p = h.client.tasks().pass(&t.id, &pass).await?;
        match want {
            Some(person) => eq(
                (&p.assignee, p.state),
                (person, TaskState::Ready),
                "the inbox passing where there is a person:",
            )?,
            None => {
                eq(
                    p.state,
                    TaskState::Blocked,
                    "the inbox passing with no person",
                )?;
                eq(p.hold.map(|h| h.kind), Some(HoldKind::Question), "hold")?;
            }
        }
    }
    Ok(())
}

async fn reopen_needs_owner(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    w.grant(
        &agent.principal,
        Verb::Read,
        format!("channel:{}", w.root()),
    )
    .await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    boss.client
        .tasks()
        .cancel(&t.id, &Reason::default())
        .await?;
    refused(
        agent.client.tasks().reopen(&t.id, &Reason::default()).await,
        ErrorCode::Forbidden,
        "its assignee reopening it",
    )
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "start_clock",
            "docs/04 rule 3 and Clocks: a task its agent does not start in time goes to the inbox, tried marked",
            &[],
            start_clock,
        ),
        Scenario::new(
            "busy_is_not_absent",
            "docs/04 Clocks: the start clock waits while the agent holds all the claims it may",
            &[],
            busy_is_not_absent,
        ),
        Scenario::new(
            "lease_expiry",
            "docs/04 rule 1: a lease that runs out ends the claim; the attempt counts; the token is stale",
            &[Need::ShortLease],
            lease_expiry,
        ),
        Scenario::new(
            "renew_keeps_it",
            "docs/04 rule 1: renewing before the lease ends keeps the claim",
            &[Need::ShortLease],
            renew_keeps_it,
        ),
        Scenario::new(
            "attempt_limit",
            "docs/04 Clocks: limits.attempt ends a claim however it is renewed, reason timeout",
            &[],
            attempt_limit,
        ),
        Scenario::new(
            "deadline_blocks",
            "docs/04 Clocks: a deadline that passes blocks the task and ends its claim; unblock drops it",
            &[],
            deadline_blocks,
        ),
        Scenario::new(
            "deadline_blocks_ready",
            "docs/04 Clocks: a ready task past its deadline is blocked and cannot be claimed",
            &[],
            deadline_blocks_ready,
        ),
        Scenario::new(
            "reopen_needs_owner",
            "docs/02: reopen takes the owner or manage on the channel",
            &[],
            reopen_needs_owner,
        ),
    ]
}
