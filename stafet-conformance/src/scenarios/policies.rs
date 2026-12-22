//! docs/20: policies are written, versioned and retired under the rule of
//! who may write what; and they decide who takes a task, at the claim and
//! at every renewal, and whether its words are instructions.

use reqwest::Method;
use stafet_proto::{
    AgentCard, ChannelPath, ErrorCode, Id, Principal, Task, TaskState, Verb,
    api::{
        Reason,
        authzen::{EvaluationRequest, NEW_TASK, NewTask, TaskAsked, Verdict},
        directory::PutAgent,
        edges::{HookMakes, HookScheme, HookSet, PutHook},
        policies::{PoliciesQuery, PolicyAction, PolicyEffect, Words},
        tasks::{ClaimRequest, ClaimResponse, CreateTask, RenewRequest},
    },
};

use crate::{
    Body, Scenario,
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

/// An agent of its own person's, with a key, and that person.
async fn person_and_agent(w: &World) -> Check<(Actor, Actor)> {
    let owner = w.user("owner").await?;
    let p = own_agent(w, &owner, "own").await?;
    Ok((owner, w.key_for(&p).await?))
}

/// Lets `who` read and post in all this scenario's channels.
async fn lets_in(w: &World, who: &[&Actor]) -> Check {
    for a in who {
        for verb in [Verb::Read, Verb::Post] {
            w.grant(&a.principal, verb, format!("channel:{}", w.root()))
                .await?;
        }
    }
    Ok(())
}

fn new_task(c: &ChannelPath) -> CreateTask {
    CreateTask {
        channel: c.clone(),
        title: None,
        text: "a task from the conformance suite".into(),
        assignee: None,
        labels: Default::default(),
        needs: vec![],
        deadline: None,
        max_attempts: None,
        budget_usd: None,
        check: None,
        data: None,
    }
}

/// Whether `by` may give `agent` a task in `c`.
async fn give(by: &Actor, c: &ChannelPath, agent: &Actor) -> Result<Task, stafet_client::Error> {
    let t = CreateTask {
        assignee: Some(agent.principal.clone()),
        ..new_task(c)
    };
    by.client.tasks().create(&t).await
}

async fn claim(agent: &Actor, id: &Id) -> Result<ClaimResponse, stafet_client::Error> {
    let req = ClaimRequest {
        id: Some(*id),
        ..ClaimRequest::default()
    };
    agent.client.tasks().claim(&req).await
}

async fn default_is_the_owners_own(w: World) -> Check {
    let (owner, agent) = person_and_agent(&w).await?;
    let other = w.user("other").await?;
    lets_in(&w, &[&owner, &other]).await?;
    let c = w.channel("p6");
    let theirs = w.task(&owner, &c, &agent.principal).await?;
    let got = ok(claim(&agent, &theirs.id).await, "its owner's task")?;
    eq(
        got.words,
        Some(Words::Instructions),
        "its owner's words, in the claim",
    )?;
    let e = match other
        .client
        .tasks()
        .create(&CreateTask {
            assignee: Some(agent.principal.clone()),
            ..new_task(&c)
        })
        .await
    {
        Err(e) => e,
        Ok(t) => return Err(fail("another's task for it refused", t.id.to_string())),
    };
    eq(
        e.code(),
        Some(ErrorCode::Forbidden),
        "another's task for it",
    )?;
    ensure(
        e.to_string().contains("builtin:own"),
        "a refusal that names what was considered",
        e.to_string(),
    )?;
    Ok(())
}

async fn takes_from_is_a_policy(w: World) -> Check {
    let (owner, agent) = person_and_agent(&w).await?;
    let other = w.user("other").await?;
    lets_in(&w, &[&owner, &other]).await?;
    let c = w.channel("p7");
    let listed = |authors: Vec<Principal>| PutAgent {
        owner: owner.principal.clone(),
        card: AgentCard {
            description: "made by the conformance suite".into(),
            skills: vec![],
        },
        takes_from: authors,
        limits: Default::default(),
        run: None,
        source: None,
        wants: vec![],
    };
    let of_agent = async || -> Check<Vec<stafet_proto::api::policies::Policy>> {
        let mut l = ok(
            owner
                .client
                .policies()
                .list(&PoliciesQuery::default())
                .await,
            "listing policies",
        )?;
        l.policies
            .retain(|p| p.principal.as_ref() == Some(&agent.principal));
        Ok(l.policies)
    };
    let put = async |authors| {
        ok(
            owner
                .client
                .agents()
                .put(&agent.principal, &listed(authors))
                .await,
            "applying the declaration",
        )
    };
    put(vec![other.principal.clone()]).await?;
    let first = of_agent().await?;
    eq(first.len(), 1, "policies its takes_from wrote")?;
    eq(
        &first[0].written_by,
        &owner.principal,
        "whose policy its takes_from is",
    )?;
    let t = w.task(&other, &c, &agent.principal).await?;
    let got = ok(claim(&agent, &t.id).await, "the listed author's task")?;
    eq(
        got.words,
        Some(Words::Instructions),
        "a listed user's words",
    )?;
    // Another list is the same policy's next version; none retires it.
    let third = w.user("third").await?;
    put(vec![third.principal.clone()]).await?;
    let second = of_agent().await?;
    eq(
        second.iter().map(|p| (p.id, p.version)).collect::<Vec<_>>(),
        vec![(first[0].id, 2)],
        "the policy after another list",
    )?;
    put(vec![]).await?;
    eq(of_agent().await?.len(), 0, "policies after an empty list")?;
    refused(
        other
            .client
            .tasks()
            .create(&CreateTask {
                assignee: Some(agent.principal.clone()),
                ..new_task(&c)
            })
            .await,
        ErrorCode::Forbidden,
        "a task by an author no longer listed",
    )
}

async fn join_is_a_policy(w: World) -> Check {
    let (owner, agent) = person_and_agent(&w).await?;
    let other = w.user("other").await?;
    let c = w.channel("p8");
    fn logs(a: &Actor) -> stafet_client::api::Log<'_> {
        a.client.log()
    }
    // Not of a channel the owner cannot read.
    refused(
        logs(&owner).join(&c, &agent.principal).await,
        ErrorCode::NotFound,
        "joining it to a channel the owner may not read",
    )?;
    lets_in(&w, &[&owner, &other]).await?;
    let e = match logs(&agent).join(&c, &agent.principal).await {
        Err(e) => e,
        Ok(m) => return Err(fail("an agent joining itself refused", format!("{m:?}"))),
    };
    eq(
        e.code(),
        Some(ErrorCode::Forbidden),
        "an agent joining itself",
    )?;
    ensure(
        e.api().is_some_and(|a| a.hint.is_some()),
        "a hint for the agent",
        e.to_string(),
    )?;
    refused(
        logs(&other).join(&c, &agent.principal).await,
        ErrorCode::Forbidden,
        "someone else joining it",
    )?;
    refused(
        give(&other, &c, &agent).await,
        ErrorCode::Forbidden,
        "another's task before it joined",
    )?;
    let m = ok(logs(&owner).join(&c, &agent.principal).await, "joining it")?;
    let again = ok(
        logs(&owner).join(&c, &agent.principal).await,
        "joining it again",
    )?;
    eq(again.policy, m.policy, "the policy of a second join")?;
    let members = ok(logs(&owner).members(&c).await, "the agents joined")?;
    eq(
        members.members.iter().map(|m| &m.agent).collect::<Vec<_>>(),
        vec![&agent.principal],
        "the agents joined",
    )?;
    let t = ok(
        give(&other, &c, &agent).await,
        "another's task after it joined",
    )?;
    taken(claim(&agent, &t.id).await, "a claim after it joined")?;
    // The policy is the join: retiring it ends it.
    retire(&owner, &m.policy).await?;
    let members = ok(logs(&owner).members(&c).await, "the agents joined")?;
    eq(members.members.len(), 0, "the agents joined after retiring")?;
    refused(
        give(&other, &c, &agent).await,
        ErrorCode::Forbidden,
        "another's task after the join's policy was retired",
    )
}

/// A claim the policies refuse finds nothing, as one that lost a race does.
fn not_taken(r: Result<ClaimResponse, stafet_client::Error>, what: &str) -> Check {
    let got = ok(r, what)?;
    ensure(
        got.task.is_none(),
        format!("{what} to find nothing"),
        "a task",
    )
}

fn taken(r: Result<ClaimResponse, stafet_client::Error>, what: &str) -> Check {
    let got = ok(r, what)?;
    ensure(
        got.task.is_some(),
        format!("{what} to get it"),
        "task: null",
    )
}

async fn forbid_beats_permit(w: World) -> Check {
    let boss = w.user("boss").await?;
    let agent = w.agent("held", &[&boss.principal]).await?;
    lets_in(&w, &[&boss, &agent]).await?;
    let c = w.channel("p9");
    let before = w.task(&boss, &c, &agent.principal).await?;
    let f = ok(
        w.admin().client.policies().create(&forbid(&c)).await,
        "a forbid",
    )?;
    not_taken(
        claim(&agent, &before.id).await,
        "a claim of a task a forbid matches",
    )?;
    let named = CreateTask {
        assignee: Some(agent.principal.clone()),
        ..new_task(&c)
    };
    let e = match boss.client.tasks().create(&named).await {
        Err(e) => e,
        Ok(t) => {
            return Err(fail("a task a forbid matches refused", t.id.to_string()));
        }
    };
    eq(
        e.code(),
        Some(ErrorCode::Forbidden),
        "a task a forbid matches",
    )?;
    ensure(
        e.to_string().contains(&f.id.to_string()),
        "a refusal that names the forbid",
        e.to_string(),
    )?;
    // Beside the forbidden channel it still works.
    let t = w.task(&boss, &w.channel("p10"), &agent.principal).await?;
    let (_, holder) = w.claim(&agent, &t.id).await?;
    ok(
        holder
            .client
            .tasks()
            .release(&t.id, &Reason::default())
            .await,
        "giving it back",
    )?;
    retire(w.admin(), &f.id).await?;
    // The refusal left the task as it was.
    taken(claim(&agent, &before.id).await, "the task once allowed")
}

async fn renewal_ends_on_a_forbid(w: World) -> Check {
    let boss = w.user("boss").await?;
    let agent = w.agent("renewer", &[&boss.principal]).await?;
    lets_in(&w, &[&boss, &agent]).await?;
    let c = w.channel("p11");
    let t = w.task(&boss, &c, &agent.principal).await?;
    let (_, holder) = w.claim(&agent, &t.id).await?;
    let renew = RenewRequest::default();
    ok(
        holder.client.tasks().renew(&t.id, &renew).await,
        "a renewal while allowed",
    )?;
    let f = ok(
        w.admin().client.policies().create(&forbid(&c)).await,
        "a forbid",
    )?;
    let e = match holder.client.tasks().renew(&t.id, &renew).await {
        Err(e) => e,
        Ok(_) => return Err(fail("a renewal under a forbid refused", "renewed")),
    };
    eq(
        e.code(),
        Some(ErrorCode::StaleClaim),
        "a renewal under a forbid",
    )?;
    let data = e.api().and_then(|a| a.data.clone()).unwrap_or_default();
    eq(
        data["ended"].as_str(),
        Some("refused"),
        "why the claim ended",
    )?;
    ensure(
        data["reason"]
            .as_str()
            .is_some_and(|r| r.contains(&f.id.to_string())),
        "a reason that names the forbid",
        &data,
    )?;
    let now = ok(boss.client.tasks().get(&t.id).await, "the task")?;
    eq(
        (now.state, now.holder.is_none(), now.attempts),
        (TaskState::Blocked, true, 0),
        "the task: back with its author, the attempt not counted",
    )?;
    retire(w.admin(), &f.id).await
}

async fn hooks_are_data_unless_obeyed(w: World) -> Check {
    let (owner, agent) = person_and_agent(&w).await?;
    let c = w.channel("p12");
    w.grant(&owner.principal, Verb::Manage, format!("channel:{c}"))
        .await?;
    let name = w.unique("hook");
    let mut h = PutHook {
        channel: c.clone(),
        makes: HookMakes::Task,
        assignee: Some(agent.principal.clone()),
        labels: Default::default(),
        scheme: HookScheme::Token,
        instructions: false,
    };
    let made = match owner.client.hooks().put(&name, &h).await {
        // A server with no master key keeps no hooks.
        Err(e) if e.code() == Some(ErrorCode::Conflict) => return Ok(()),
        r => match ok(r, "the agent's owner making a hook for it")? {
            HookSet::Created(made) => made,
            HookSet::Changed(_) => return Err(fail("a new hook's key and secret", "neither")),
        },
    };
    for (instructions, words) in [(false, Words::Data), (true, Words::Instructions)] {
        h.instructions = instructions;
        let set = ok(
            owner.client.hooks().put(&name, &h).await,
            "the agent's owner changing the hook",
        )?;
        eq(set.hook().instructions, instructions, "the hook's option")?;
        let r = w
            .raw()
            .send(
                Method::POST,
                &format!("/hooks/{}/deliver", made.key),
                None,
                &[("x-hook-token", made.secret.expose())],
                Body::Json(serde_json::json!({ "title": format!("{instructions}") })),
            )
            .await
            .map_err(|e| fail("an answer", e))?;
        ensure((200..300).contains(&r.status), "a delivery taken", r.status)?;
        let id: Id = r.body["message"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| fail("the message's ID", "none"))?;
        let t = ok(owner.client.tasks().get(&id).await, "the hook's task")?;
        eq(&t.assignee, &agent.principal, "who the hook's task is for")?;
        let got = ok(claim(&agent, &id).await, "claiming the hook's task")?;
        eq(got.words, Some(words), "the hook's words, in the claim")?;
        let holder = w.actor(
            agent.principal.clone(),
            got.token.ok_or_else(|| fail("a token", "none"))?,
        );
        eq(
            holder.client.log().message(&id).await?.trusted,
            Some(instructions),
            "trusted, the hook's words:",
        )?;
        ok(
            holder.client.tasks().release(&id, &Reason::default()).await,
            "giving it back",
        )?;
    }
    ok(
        owner.client.hooks().delete(&name).await,
        "removing the hook",
    )
}

async fn can_answers_with_the_policies(w: World) -> Check {
    let (owner, agent) = person_and_agent(&w).await?;
    let other = w.user("other").await?;
    lets_in(&w, &[&owner, &other]).await?;
    let c = w.channel("p13");
    let by = |author: &Actor| {
        TaskAsked::New(NewTask {
            channel: c.clone(),
            author: author.principal.clone(),
            origin: None,
        })
    };
    let take = |t: &TaskAsked| EvaluationRequest::policy(&agent.principal, PolicyAction::Take, t);
    let ids = |refs: &[stafet_proto::api::authzen::PolicyRef]| -> Vec<String> {
        refs.iter().map(|p| p.id.clone()).collect()
    };
    // The default allows the owner's own, and is named as what did.
    let yes = ok(
        owner.client.access().can(&take(&by(&owner))).await,
        "asking about a task its owner might post",
    )?;
    eq(
        (yes.decision, yes.context.verdict, yes.context.words),
        (true, Verdict::Allow, Some(Words::Instructions)),
        "the answer about its owner's task",
    )?;
    eq(
        ids(&yes.context.deciding),
        vec!["builtin:own".to_owned()],
        "what allowed it",
    )?;
    // Nothing permits another's; the answer lists what applied.
    let permit = ok(
        owner
            .client
            .policies()
            .create(&format!(
                "permit (principal == Agent::\"{}\", action == Action::\"take\", resource in Channel::\"{c}\") when {{ resource.author == Actor::\"user:nobody\" }};",
                agent.principal.name()
            ))
            .await,
        "a permit that does not match",
    )?;
    let no = ok(
        owner.client.access().can(&take(&by(&other))).await,
        "asking about a task another might post",
    )?;
    eq(
        (no.decision, no.context.verdict),
        (false, Verdict::NoPermitMatched),
        "the answer about another's task",
    )?;
    eq(no.context.deciding.len(), 0, "policies that decided it")?;
    let mut applied = ids(&no.context.applied);
    applied.sort();
    eq(
        applied,
        vec!["builtin:own".to_owned(), permit.id.to_string()],
        "the policies that applied",
    )?;
    // A task there is, by its ID; and a forbid that then stops it, named.
    let t = w.task(&owner, &c, &agent.principal).await?;
    let real = take(&TaskAsked::Existing(t.id));
    let yes = ok(owner.client.access().can(&real).await, "asking by ID")?;
    eq(yes.decision, true, "the answer about a task there is")?;
    let f = ok(
        w.admin().client.policies().create(&forbid(&c)).await,
        "a forbid",
    )?;
    let no = ok(
        agent.client.access().can(&real).await,
        "the agent asking about itself",
    )?;
    eq(
        (no.decision, no.context.verdict),
        (false, Verdict::Forbidden),
        "the answer under a forbid",
    )?;
    eq(
        ids(&no.context.deciding),
        vec![f.id.to_string()],
        "the policy that decided it",
    )?;
    // Another person learns nothing about an agent that is not theirs; an
    // admin may ask about any.
    refused(
        other.client.access().can(&real).await,
        ErrorCode::Forbidden,
        "asking about another person's agent",
    )?;
    let admins = ok(
        w.admin().client.access().can(&real).await,
        "an admin asking",
    )?;
    eq(admins.decision, false, "the answer to an admin")?;
    // A task's own facts are the board's to say.
    let mut both = real.clone();
    both.resource.properties = take(&by(&owner)).resource.properties;
    refused(
        owner.client.access().can(&both).await,
        ErrorCode::Invalid,
        "an ID with the facts of a new task",
    )?;
    both.resource.id = NEW_TASK.into();
    ok(
        owner.client.access().can(&both).await,
        "the same facts for a new task",
    )?;
    retire(w.admin(), &f.id).await?;
    retire(&owner, &permit.id).await
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "policies_default_is_the_owners_own",
            "docs/20: with no policy, an agent takes only tasks its own owner posted and started",
            &[],
            default_is_the_owners_own,
        ),
        Scenario::new(
            "policies_takes_from",
            "docs/06 and docs/20: takes_from is one policy of the owner's: written, replaced, retired when empty",
            &[],
            takes_from_is_a_policy,
        ),
        Scenario::new(
            "policies_join",
            "docs/09 and docs/20: a join is a policy its owner writes; agents and others may not",
            &[],
            join_is_a_policy,
        ),
        Scenario::new(
            "policies_forbid_beats_permit",
            "docs/20: one forbid that matches refuses the claim, and the refusal names it",
            &[],
            forbid_beats_permit,
        ),
        Scenario::new(
            "policies_renewal_ends_on_a_forbid",
            "docs/04 and docs/20: a renewal the policies refuse ends the claim: stale_claim, ended: refused",
            &[],
            renewal_ends_on_a_forbid,
        ),
        Scenario::new(
            "policies_hook_words_are_data",
            "docs/11 and docs/20: a hook's task is data to its agent unless an obey permit says otherwise",
            &[],
            hooks_are_data_unless_obeyed,
        ),
        Scenario::new(
            "policies_can_take",
            "docs/09 POST /can and docs/20: may an agent take a task, there or not yet, with the policies that decided or applied; only its owner, itself and admins may ask",
            &[],
            can_answers_with_the_policies,
        ),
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
