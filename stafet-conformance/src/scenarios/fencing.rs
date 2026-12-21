//! docs/02 Routes and docs/04 rule 1: every holder route takes only the
//! live holder, the attempt token of the current epoch. A token from an
//! ended claim gets 409 `stale_claim` and changes nothing.

use stafet_client::Client;
use stafet_proto::{
    ErrorCode, HoldKind, Id, Limits, Task, TaskState,
    api::{
        Reason,
        tasks::{
            BlockRequest, CompleteRequest, FailRequest, PassRequest, PreemptRequest, RenewRequest,
        },
    },
};

use super::tasks::{boss_and_agent, new_task};
use crate::{
    Scenario,
    check::{Check, eq, refused},
    world::World,
};

/// Every route a holder calls, by name, made with `c`.
async fn holder_route(c: &Client, id: &Id, route: &str) -> Result<(), stafet_client::Error> {
    let t = c.tasks();
    match route {
        "renew" => t.renew(id, &RenewRequest::default()).await.map(drop),
        "complete" => t
            .complete(
                id,
                &CompleteRequest {
                    text: "x".into(),
                    ..CompleteRequest::default()
                },
            )
            .await
            .map(drop),
        "fail" => t
            .fail(
                id,
                &FailRequest {
                    text: "x".into(),
                    retry: true,
                    kind: None,
                },
            )
            .await
            .map(drop),
        "release" => t.release(id, &Reason::default()).await.map(drop),
        "pass" => t
            .pass(id, &PassRequest { reason: "x".into() })
            .await
            .map(drop),
        "block" => t
            .block(
                id,
                &BlockRequest {
                    request: None,
                    kind: HoldKind::Question,
                    text: "x".into(),
                },
            )
            .await
            .map(drop),
        _ => unreachable!("no holder route {route}"),
    }
}

const HOLDER_ROUTES: [&str; 6] = ["renew", "complete", "fail", "release", "pass", "block"];

fn same(a: &Task, b: &Task) -> bool {
    (
        a.state,
        a.epoch,
        a.attempts,
        &a.assignee,
        a.holder.as_ref().map(|h| &h.agent),
    ) == (
        b.state,
        b.epoch,
        b.attempts,
        &b.assignee,
        b.holder.as_ref().map(|h| &h.agent),
    )
}

/// An old token on every holder route, after the claim it came from was
/// ended by `end` and the task claimed again.
async fn stale_after(w: &World, end: &str) -> Check {
    let limits = Limits {
        concurrent: Some(10),
        ..Limits::default()
    };
    let (boss, agent) = boss_and_agent(w, limits).await?;
    for route in HOLDER_ROUTES {
        let t = boss
            .client
            .tasks()
            .create(&new_task(w, Some(&agent.principal)))
            .await?;
        let (_, old) = w.claim(&agent, &t.id).await?;
        match end {
            "release" => drop(
                old.client
                    .tasks()
                    .release(&t.id, &Reason::default())
                    .await?,
            ),
            "preempt" => drop(
                boss.client
                    .tasks()
                    .preempt(&t.id, &PreemptRequest { reason: "x".into() })
                    .await?,
            ),
            _ => unreachable!(),
        }
        let (_, new) = w.claim(&agent, &t.id).await?;
        let before = boss.client.tasks().get(&t.id).await?;
        refused(
            holder_route(&old.client, &t.id, route).await,
            ErrorCode::StaleClaim,
            &format!("{route} with the token of a claim ended by {end}"),
        )?;
        let after = boss.client.tasks().get(&t.id).await?;
        eq(
            same(&before, &after),
            true,
            &format!("the task unchanged by a stale {route}"),
        )?;
        eq(after.epoch, 2, "epoch")?;
        // The live holder still can.
        holder_route(&new.client, &t.id, route).await?;
    }
    Ok(())
}

async fn stale_after_release(w: World) -> Check {
    stale_after(&w, "release").await
}

async fn stale_after_preempt(w: World) -> Check {
    stale_after(&w, "preempt").await
}

/// The agent's own credential is not the holder: only the attempt token is.
async fn agent_token_is_not_the_holder(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    // It may read the channel, so a refusal is about holding, not seeing.
    w.grant(
        &agent.principal,
        stafet_proto::Verb::Read,
        format!("channel:{}", w.root()),
    )
    .await?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (_, _holder) = w.claim(&agent, &t.id).await?;
    for route in ["renew", "complete", "fail", "release", "pass"] {
        let r = holder_route(&agent.client, &t.id, route).await;
        let code = r.as_ref().err().and_then(|e| e.code());
        if code != Some(ErrorCode::StaleClaim) && code != Some(ErrorCode::Forbidden) {
            refused(
                r,
                ErrorCode::StaleClaim,
                &format!("{route} with the agent's own token"),
            )?;
        }
    }
    let now = boss.client.tasks().get(&t.id).await?;
    eq(
        (now.state, now.epoch),
        (TaskState::Claimed, 1),
        "the task after the agent's own token tried:",
    )
}

/// Of a holder's racing complete and the owner's preempt, one wins, and
/// the task shows only the winner's change.
async fn complete_races_preempt(w: World) -> Check {
    let limits = Limits {
        concurrent: Some(10),
        ..Limits::default()
    };
    let (boss, agent) = boss_and_agent(&w, limits).await?;
    for _ in 0..10 {
        let t = boss
            .client
            .tasks()
            .create(&new_task(&w, Some(&agent.principal)))
            .await?;
        let (_, h) = w.claim(&agent, &t.id).await?;
        let done = CompleteRequest {
            text: "done".into(),
            ..CompleteRequest::default()
        };
        let stop = PreemptRequest {
            reason: "stop".into(),
        };
        let (ht, bt) = (h.client.tasks(), boss.client.tasks());
        let (c, p) = tokio::join!(ht.complete(&t.id, &done), bt.preempt(&t.id, &stop));
        let now = boss.client.tasks().get(&t.id).await?;
        match (c.is_ok(), p.is_ok()) {
            (true, false) => {
                eq(now.state, TaskState::Completed, "state when complete won")?;
                refused(p, ErrorCode::WrongState, "the preempt that lost")?;
            }
            (false, true) => {
                eq(
                    (now.state, now.outcome.is_none()),
                    (TaskState::Ready, true),
                    "state and outcome when preempt won:",
                )?;
                refused(c, ErrorCode::StaleClaim, "the complete that lost")?;
            }
            both => eq(
                both,
                (true, false),
                "exactly one of complete and preempt to win",
            )?,
        }
    }
    Ok(())
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "stale_after_release",
            "docs/02 Routes: a released claim's token gets 409 stale_claim on every holder route and changes nothing",
            &[],
            stale_after_release,
        ),
        Scenario::new(
            "stale_after_preempt",
            "docs/04 rule 1: a preempted claim's token gets 409 stale_claim on every holder route",
            &[],
            stale_after_preempt,
        ),
        Scenario::new(
            "agent_token_is_not_the_holder",
            "docs/02 Routes: H is the attempt token, not the agent's own credential",
            &[],
            agent_token_is_not_the_holder,
        ),
        Scenario::new(
            "complete_races_preempt",
            "docs/00 piece 3: of a completion and a preempt racing, exactly one takes effect",
            &[],
            complete_races_preempt,
        ),
    ]
}
