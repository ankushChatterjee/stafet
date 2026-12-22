//! docs/06 versions: a digest per applied declaration, rollback as a new
//! version, a claim that records the version it started with; and docs/03:
//! `dispatch` is gone.

use stafet_proto::{
    Agent, ErrorCode, Limits,
    api::{directory::PutAgent, log::PutChannelSettings},
};

use super::tasks::{boss_and_agent, new_task};
use crate::{
    Scenario,
    check::{Check, ensure, eq, ok, refused},
    world::World,
};

/// `a`'s declaration with its card's description changed.
fn changed(a: &Agent, about: &str) -> PutAgent {
    let mut card = a.card.clone();
    card.description = about.into();
    PutAgent {
        owner: a.owner.clone(),
        card,
        takes_from: a.takes_from.clone(),
        wants: a.wants.clone(),
        limits: a.limits.clone(),
        run: a.run.clone(),
        source: a.source.clone(),
    }
}

async fn digests_and_rollback(w: World) -> Check {
    let agent = w.agent("versioned", &[]).await?;
    let admin = &w.admin().client;
    let name = &agent.principal;
    let v1 = ok(admin.agents().get(name).await, "reading the agent")?;
    ensure(
        v1.digest.starts_with("sha256:") && v1.digest.len() == 71,
        "a digest of sha256: and 64 hex digits",
        &v1.digest,
    )?;
    // The same declaration again is no new version.
    let same = ok(
        admin
            .agents()
            .put(name, &changed(&v1, &v1.card.description))
            .await,
        "applying the same declaration",
    )?;
    eq(
        (same.version, &same.digest),
        (1, &v1.digest),
        "a repeated declaration",
    )?;
    // A different one is the next version, with another digest.
    let v2 = ok(
        admin.agents().put(name, &changed(&v1, "second")).await,
        "applying a changed declaration",
    )?;
    eq(v2.version, 2, "the next version")?;
    ensure(v2.digest != v1.digest, "a new digest", &v2.digest)?;
    // Rolling back copies the earlier declaration as version 3.
    let v3 = ok(
        admin.agents().rollback(name, None).await,
        "rolling back to the previous version",
    )?;
    eq(
        (v3.version, &v3.digest),
        (3, &v1.digest),
        "the rolled-back version",
    )?;
    eq(
        &v3.card.description,
        &v1.card.description,
        "the rolled-back declaration",
    )?;
    let all = ok(admin.agents().versions(name).await, "reading the history")?;
    let seen: Vec<_> = all
        .versions
        .iter()
        .map(|v| (v.version, v.rolled_back_to))
        .collect();
    eq(
        seen,
        vec![(3, Some(1)), (2, None), (1, None)],
        "the history, newest first",
    )?;
    // Rolling back to what is in force changes nothing; nonsense is refused.
    let again = ok(
        admin.agents().rollback(name, Some(1)).await,
        "rolling back to the same",
    )?;
    eq(again.version, 3, "a rollback to the declaration in force")?;
    refused(
        admin.agents().rollback(name, Some(99)).await,
        ErrorCode::Invalid,
        "rolling back to a version that is not there",
    )?;
    // A stranger may not.
    let stranger = w.user("stranger").await?;
    refused(
        stranger.client.agents().rollback(name, None).await,
        ErrorCode::Forbidden,
        "a stranger rolling an agent back",
    )
}

async fn claim_records_its_version(w: World) -> Check {
    let (boss, agent) = boss_and_agent(&w, Limits::default()).await?;
    let admin = &w.admin().client;
    let v1 = ok(
        admin.agents().get(&agent.principal).await,
        "reading the agent",
    )?;
    let t = boss
        .client
        .tasks()
        .create(&new_task(&w, Some(&agent.principal)))
        .await?;
    let (task, _) = w.claim(&agent, &t.id).await?;
    let h = task
        .holder
        .as_ref()
        .ok_or_else(|| crate::check::fail("a holder", "none"))?;
    eq(
        (h.version, h.digest.as_deref()),
        (Some(v1.version), Some(v1.digest.as_str())),
        "the version the claim recorded",
    )?;
    // A new version applied meanwhile leaves the claim as it was.
    ok(
        admin
            .agents()
            .put(&agent.principal, &changed(&v1, "later"))
            .await,
        "applying a new version",
    )?;
    let again = ok(boss.client.tasks().get(&t.id).await, "reading the task")?;
    let h = again
        .holder
        .as_ref()
        .ok_or_else(|| crate::check::fail("a holder", "none"))?;
    eq(
        h.version,
        Some(v1.version),
        "the held claim's version after a new one",
    )
}

async fn dispatch_is_refused(w: World) -> Check {
    let c = w.channel("dispatch");
    for d in ["queue", "offers"] {
        let s = PutChannelSettings {
            dispatch: Some(d.into()),
            ..Default::default()
        };
        refused(
            w.admin().client.log().put_settings(&c, &s).await,
            ErrorCode::Invalid,
            &format!("setting dispatch to {d}"),
        )?;
    }
    for j in ["open", "closed"] {
        let s = PutChannelSettings {
            join: Some(j.into()),
            ..Default::default()
        };
        refused(
            w.admin().client.log().put_settings(&c, &s).await,
            ErrorCode::Invalid,
            &format!("setting join to {j}"),
        )?;
    }
    Ok(())
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "agent_versions_digest_and_rollback",
            "docs/06 Versions: a digest per version, a rollback is a new version, history only grows",
            &[],
            digests_and_rollback,
        ),
        Scenario::new(
            "claim_records_the_agent_version",
            "docs/06 Versions: a claim records the version and digest it started with",
            &[],
            claim_records_its_version,
        ),
        Scenario::new(
            "dispatch_setting_is_refused",
            "docs/03 Settings: there is one dispatch mode; setting `dispatch` is refused",
            &[],
            dispatch_is_refused,
        ),
    ]
}
