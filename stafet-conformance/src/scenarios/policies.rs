//! docs/20: policies are written, versioned and retired under the rule of
//! who may write what. Nothing here depends on the decision being used
//! when tasks are offered or claimed: it is not yet.

use stafet_proto::{
    AgentCard, ChannelPath, ErrorCode, Id, Principal, Verb,
    api::{
        directory::PutAgent,
        policies::{PoliciesQuery, PolicyAction, PolicyEffect},
    },
};

use crate::{
    Scenario,
    check::{Check, ensure, eq, fail, ok, refused},
    world::{Actor, World},
};

fn forbid(path: &ChannelPath) -> String {
    format!("forbid (principal, action == Action::\"take\", resource in Channel::\"{path}\");")
}

fn permit_agent(agent: &Principal, path: &ChannelPath) -> String {
    format!(
        "permit (principal == Agent::\"{}\", action == Action::\"take\", resource in Channel::\"{path}\");",
        agent.name()
    )
}

/// A user's own agent, registered by the user.
async fn own_agent(w: &World, owner: &Actor, name: &str) -> Check<Principal> {
    let p = Principal::agent(&format!("cf/{}", w.unique(name)))
        .map_err(|e| fail("an agent name", e.0))?;
    let decl = PutAgent {
        owner: owner.principal.clone(),
        card: AgentCard {
            description: "made by the conformance suite".into(),
            skills: vec![],
        },
        takes_from: vec![],
        limits: Default::default(),
        run: None,
        source: None,
        wants: vec![],
    };
    w.remove_later(&p);
    ok(
        owner.client.agents().put(&p, &decl).await,
        "registering the agent",
    )?;
    Ok(p)
}

async fn retire(a: &Actor, id: &Id) -> Check {
    ok(a.client.policies().retire(id, None).await, "retiring").map(|_| ())
}

async fn write_read_retire(w: World) -> Check {
    let admin = &w.admin().client;
    let c = w.channel("p1");
    let p = ok(admin.policies().create(&forbid(&c)).await, "a forbid")?;
    eq(p.version, 1, "its first version")?;
    eq(p.effect, PolicyEffect::Forbid, "its effect")?;
    eq(p.action, PolicyAction::Take, "its action")?;
    eq(p.path.clone(), Some(c.clone()), "the path it names")?;
    // The same source again is not a new version; a different one is.
    let same = ok(
        admin.policies().replace(&p.id, &forbid(&c)).await,
        "a repeat",
    )?;
    eq(same.version, 1, "a repeat of the source")?;
    let deeper = c.child("deeper").map_err(|e| fail("a path", e.0))?;
    let v2 = ok(
        admin.policies().replace(&p.id, &forbid(&deeper)).await,
        "a replacement",
    )?;
    eq(v2.version, 2, "the replacement's version")?;
    eq(v2.path.clone(), Some(deeper.clone()), "its new path")?;
    // Found by path prefix, and by writer; every version with `history`.
    let found = ok(
        admin
            .policies()
            .list(&PoliciesQuery {
                under: Some(c.clone()),
                history: true,
                ..Default::default()
            })
            .await,
        "listing under the path",
    )?;
    eq(found.policies.len(), 1, "policies under the path")?;
    eq(found.policies[0].history.len(), 2, "its versions")?;
    let by = ok(
        admin
            .policies()
            .list(&PoliciesQuery {
                writer: Some(w.admin().principal.clone()),
                under: Some(c.clone()),
                ..Default::default()
            })
            .await,
        "listing by writer",
    )?;
    eq(by.policies.len(), 1, "policies by the writer")?;
    // Retired: not listed unless asked for, not written again, still there.
    let gone = ok(
        admin.policies().retire(&p.id, Some("done")).await,
        "retiring",
    )?;
    ensure(
        gone.retired_at.is_some(),
        "a retired_at",
        format!("{gone:?}"),
    )?;
    let live = ok(
        admin
            .policies()
            .list(&PoliciesQuery {
                under: Some(c.clone()),
                ..Default::default()
            })
            .await,
        "listing live ones",
    )?;
    eq(live.policies.len(), 0, "live policies after retiring")?;
    let all = ok(
        admin
            .policies()
            .list(&PoliciesQuery {
                under: Some(c.clone()),
                retired: true,
                ..Default::default()
            })
            .await,
        "listing with retired",
    )?;
    eq(all.policies.len(), 1, "policies with the retired one")?;
    refused(
        admin.policies().replace(&p.id, &forbid(&c)).await,
        ErrorCode::Conflict,
        "replacing a retired policy",
    )?;
    let kept = ok(admin.policies().get(&p.id, true).await, "reading it back")?;
    eq(kept.history.len(), 2, "the versions kept")
}

async fn vetting(w: World) -> Check {
    let admin = &w.admin().client;
    for (what, src) in [
        ("not Cedar", "this is not cedar".to_owned()),
        (
            "two policies",
            format!("{} {}", forbid(&w.channel("p2")), forbid(&w.channel("p2"))),
        ),
        (
            "an action other than take or obey",
            "forbid (principal, action == Action::\"read\", resource);".to_owned(),
        ),
    ] {
        let e = match admin.policies().create(&src).await {
            Err(e) => e,
            Ok(p) => return Err(fail(format!("{what} refused"), format!("{p:?}"))),
        };
        eq(e.code(), Some(ErrorCode::Invalid), what)?;
        ensure(
            e.api().is_some_and(|a| a.hint.is_some()),
            format!("{what}: a hint"),
            e.to_string(),
        )?;
    }
    Ok(())
}

async fn permit_needs_the_agents_owner(w: World) -> Check {
    let owner = w.user("owner").await?;
    let other = w.user("other").await?;
    let agent = own_agent(&w, &owner, "mine").await?;
    let c = w.channel("p3");
    // Another person's agent is not yours to permit, and a permit that names
    // nobody is never written, by anyone.
    refused(
        other
            .client
            .policies()
            .create(&permit_agent(&agent, &c))
            .await,
        ErrorCode::Forbidden,
        "permitting another person's agent",
    )?;
    refused(
        w.admin()
            .client
            .policies()
            .create(&permit_agent(&agent, &c))
            .await,
        ErrorCode::Forbidden,
        "an admin permitting another person's agent",
    )?;
    refused(
        w.admin()
            .client
            .policies()
            .create(&format!(
                "permit (principal, action == Action::\"take\", resource in Channel::\"{c}\");"
            ))
            .await,
        ErrorCode::Forbidden,
        "a permit for any principal",
    )?;
    let p = ok(
        owner
            .client
            .policies()
            .create(&permit_agent(&agent, &c))
            .await,
        "the owner's permit",
    )?;
    // The owner's policy is not another's to change or retire.
    refused(
        other.client.policies().retire(&p.id, None).await,
        ErrorCode::NotFound,
        "another person retiring it (it is not theirs to see)",
    )?;
    retire(&owner, &p.id).await
}

async fn forbid_needs_manage(w: World) -> Check {
    let u = w.user("manager").await?;
    let c = w.channel("p4");
    refused(
        u.client.policies().create(&forbid(&c)).await,
        ErrorCode::Forbidden,
        "a forbid by someone who does not manage the path",
    )?;
    w.grant(&u.principal, Verb::Manage, format!("channel:{c}"))
        .await?;
    let below = c.child("below").map_err(|e| fail("a path", e.0))?;
    let p = ok(
        u.client.policies().create(&forbid(&below)).await,
        "a forbid below a path the writer manages",
    )?;
    refused(
        u.client
            .policies()
            .create("forbid (principal, action == Action::\"take\", resource);")
            .await,
        ErrorCode::Forbidden,
        "a forbid everywhere by someone who is not an admin",
    )?;
    retire(&u, &p.id).await
}

async fn agents_do_not_write(w: World) -> Check {
    let a = w.agent("writer", &[]).await?;
    let c = w.channel("p5");
    w.grant(&a.principal, Verb::Manage, format!("channel:{c}"))
        .await?;
    refused(
        a.client.policies().create(&forbid(&c)).await,
        ErrorCode::Forbidden,
        "an agent writing a policy, though it manages the channel",
    )?;
    let p = ok(
        w.admin().client.policies().create(&forbid(&c)).await,
        "an admin's forbid",
    )?;
    refused(
        a.client.policies().retire(&p.id, None).await,
        ErrorCode::Forbidden,
        "an agent retiring a policy",
    )?;
    retire(w.admin(), &p.id).await
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "policies_write_read_retire",
            "docs/20: a policy is made, replaced as a new version, found by path and writer, and retired; versions stay",
            &[],
            write_read_retire,
        ),
        Scenario::new(
            "policies_are_vetted",
            "docs/20: a source that is not exactly one allowed policy is refused as invalid, with a hint",
            &[],
            vetting,
        ),
        Scenario::new(
            "policies_permit_needs_the_agents_owner",
            "docs/20 who may write what: a permit only for agents of an account the writer acts as",
            &[],
            permit_needs_the_agents_owner,
        ),
        Scenario::new(
            "policies_forbid_needs_manage",
            "docs/20 who may write what: a forbid by an admin, or by whoever manages the path it names",
            &[],
            forbid_needs_manage,
        ),
        Scenario::new(
            "policies_agents_do_not_write",
            "docs/20: only people and service accounts write policies; an agent is refused",
            &[],
            agents_do_not_write,
        ),
    ]
}
