//! docs/09 Names, docs/11 and docs/03: a name is a claim, removing a name
//! ends what was given to it, a hook's `for` needs `instruct`, a channel's
//! person is a person; and docs/02: a thread is read in pages to its end.

use stafet_proto::{
    AgentCard, ErrorCode, Principal, Verb,
    api::{
        access::GrantsQuery,
        directory::PutAgent,
        edges::{HookMakes, HookScheme, PutHook},
        log::{PutChannelSettings, ThreadQuery},
    },
};

use super::log::post;
use crate::{
    Scenario,
    check::{Check, ensure, eq, fail, ok, refused},
    world::World,
};

fn decl(owner: &Principal) -> PutAgent {
    PutAgent {
        owner: owner.clone(),
        card: AgentCard {
            description: "made by the conformance suite".into(),
            skills: vec![],
        },
        takes_from: vec![],
        limits: Default::default(),
        run: None,
        source: None,
        wants: vec![],
    }
}

fn agent_name(w: &World, name: &str) -> Check<Principal> {
    Principal::agent(&format!("cf/{}", w.unique(name))).map_err(|e| fail("an agent name", e.0))
}

async fn claimed_names(w: World) -> Check {
    let u = w.user("claimer").await?;
    // A free name: anyone may register it as their own.
    let fresh = agent_name(&w, "fresh")?;
    w.remove_later(&fresh);
    ok(
        u.client.agents().put(&fresh, &decl(&u.principal)).await,
        "registering a free name",
    )?;
    // A grant names it, though nobody registered it.
    // (`instruct` is the verb an agent may still be granted.)
    let taken = agent_name(&w, "taken")?;
    let target = agent_name(&w, "target")?;
    let c = target.name().to_owned();
    w.grant(&taken, Verb::Instruct, format!("agent:{c}"))
        .await?;
    let r = u.client.agents().put(&taken, &decl(&u.principal)).await;
    if let Err(e) = &r {
        ensure(
            !e.to_string().contains(c.as_str()),
            "a refusal that does not say what refers to the name",
            e.to_string(),
        )?;
    }
    refused(
        r,
        ErrorCode::Forbidden,
        "registering a name a grant refers to",
    )?;
    // The helper's names, whether or not a helper runs.
    for n in ["open", "ranker", "sender"] {
        let p = Principal::agent(n).map_err(|e| fail("an agent name", e.0))?;
        refused(
            u.client.agents().put(&p, &decl(&u.principal)).await,
            ErrorCode::Forbidden,
            &format!("a user registering agent:{n}"),
        )?;
    }
    // An admin may take a claimed name over.
    w.remove_later(&taken);
    ok(
        w.admin()
            .client
            .agents()
            .put(&taken, &decl(&w.admin().principal))
            .await,
        "an admin registering a claimed name",
    )?;
    Ok(())
}

async fn removal_ends_everything(w: World) -> Check {
    let boss = w.user("boss").await?;
    let a = w.agent("removed", &[&boss.principal]).await?;
    let c = w.channel("removed");
    let target = agent_name(&w, "target")?;
    w.grant(
        &a.principal,
        Verb::Instruct,
        format!("agent:{}", target.name()),
    )
    .await?;
    ok(
        w.admin().client.agents().delete(&a.principal).await,
        "removing the agent",
    )?;
    // Its key ended with it.
    let r = a.client.log().messages(&c, &Default::default()).await;
    refused(r, ErrorCode::Unauthenticated, "the removed agent's API key")?;
    // No grant to it or on it is left, hand-written or from takes_from.
    let admin = &w.admin().client;
    let to = ok(
        admin
            .access()
            .grants(&GrantsQuery {
                principal: Some(a.principal.clone()),
                resource: None,
            })
            .await,
        "listing grants to the agent",
    )?;
    eq(to.grants.len(), 0, "grants to the removed agent")?;
    let on = ok(
        admin
            .access()
            .grants(&GrantsQuery {
                principal: None,
                resource: Some(
                    format!("agent:{}", a.principal.name())
                        .parse()
                        .map_err(|e: stafet_proto::Invalid| fail("a resource", e.0))?,
                ),
            })
            .await,
        "listing grants on the agent",
    )?;
    eq(on.grants.len(), 0, "grants on the removed agent")?;
    // So the name is free again, and starts clean for whoever takes it.
    let next = w.user("next-owner").await?;
    w.remove_later(&a.principal);
    ok(
        next.client
            .agents()
            .put(&a.principal, &decl(&next.principal))
            .await,
        "registering the removed name again",
    )?;
    Ok(())
}

async fn hook_for_needs_instruct(w: World) -> Check {
    let u = w.user("hook-maker").await?;
    let c = w.channel("hooks");
    w.grant(&u.principal, Verb::Manage, format!("channel:{c}"))
        .await?;
    let a = w.agent("hooked", &[]).await?;
    let name = w.unique("hook");
    let h = PutHook {
        channel: c.clone(),
        makes: HookMakes::Task,
        assignee: Some(a.principal.clone()),
        labels: Default::default(),
        scheme: HookScheme::Standard,
    };
    refused(
        u.client.hooks().put(&name, &h).await,
        ErrorCode::Forbidden,
        "a hook for an agent its maker may not instruct",
    )?;
    w.grant(&u.principal, Verb::Instruct, a.principal.to_string())
        .await?;
    match u.client.hooks().put(&name, &h).await {
        Ok(_) => ok(u.client.hooks().delete(&name).await, "removing the hook"),
        // A server with no master key keeps no hooks: the refusal above is
        // still the instruct check's, since it comes first.
        Err(e) if e.code() == Some(ErrorCode::Conflict) => Ok(()),
        Err(e) => Err(fail(
            "a hook for an agent its maker instructs",
            e.to_string(),
        )),
    }
}

async fn thread_pages(w: World) -> Check {
    let a = &w.admin().client;
    let c = w.channel("pages");
    let root = a.log().post(&c, &post("root")).await?;
    let mut want = vec![root.seq];
    for i in 0..5 {
        let mut m = post(&format!("reply {i}"));
        m.thread = Some(root.id);
        want.push(a.log().post(&c, &m).await?.seq);
    }
    let mut seen = vec![];
    let mut after = 0;
    for _ in 0..10 {
        let q = ThreadQuery {
            after_seq: Some(after),
            limit: Some(2),
        };
        let page = ok(a.log().thread(&root.id, &q).await, "a page of the thread")?;
        ensure(
            page.messages.len() <= 2,
            "at most `limit` messages",
            page.messages.len(),
        )?;
        seen.extend(page.messages.iter().map(|m| m.seq));
        match page.next {
            Some(n) => after = n,
            None => break,
        }
    }
    eq(seen, want, "the thread's seqs, page after page, to the end")
}

async fn person_is_a_user(w: World) -> Check {
    let a = &w.admin().client;
    let c = w.channel("person");
    let agent = w.agent("not-a-person", &[]).await?;
    let s = PutChannelSettings {
        person: Some(agent.principal.clone()),
        start_deadline: None,
        ..Default::default()
    };
    refused(
        a.log().put_settings(&c, &s).await,
        ErrorCode::Invalid,
        "an agent as a channel's person",
    )?;
    let u = w.user("person").await?;
    let s = PutChannelSettings {
        person: Some(u.principal.clone()),
        start_deadline: None,
        ..Default::default()
    };
    ok(
        a.log().put_settings(&c, &s).await,
        "a user as a channel's person",
    )?;
    Ok(())
}

pub(super) fn all() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "names_claimed_need_an_admin",
            "docs/09 Names: a name something refers to, and the helper's, need an admin to register",
            &[],
            claimed_names,
        ),
        Scenario::new(
            "names_removal_ends_everything",
            "docs/09 Names: removing an agent ends its keys and every grant to it or on it",
            &[],
            removal_ends_everything,
        ),
        Scenario::new(
            "hook_for_needs_instruct",
            "docs/11: a hook's `for` needs `instruct` on that agent from whoever sets it",
            &[],
            hook_for_needs_instruct,
        ),
        Scenario::new(
            "thread_pages_to_the_end",
            "docs/02: a thread comes in pages of at most `limit`; following `next` reads it all, once",
            &[],
            thread_pages,
        ),
        Scenario::new(
            "channel_person_is_a_user",
            "docs/03: a channel's person is a user, never an agent",
            &[],
            person_is_a_user,
        ),
    ]
}
