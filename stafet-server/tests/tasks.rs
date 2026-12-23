//! Tasks over HTTP on a real server and Postgres: the life of one, who may
//! do what to it, and the fence on a holder that has lost its claim.

mod common;

use common::*;
use serde_json::json;
use stafet_proto::Verb;

#[tokio::test]
async fn a_task_is_made_claimed_worked_and_completed() {
    let s = server(300).await;
    agent_of(&s, "fixer", "user:fixer-owner", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web/ci", "agent:fixer").await;
    let t = task(&ada, &id).await;
    assert_eq!(
        (t["state"].as_str(), t["title"].as_str()),
        (Some("ready"), Some("fix the build"))
    );
    assert_eq!(t["due"]["kind"], "start");

    // The agent's owner may not read the channel, so the agent may not;
    // its attempt still reads and replies in its own task's thread.
    let fixer = s.caller("agent:fixer").await;
    assert_eq!(fixer.get(&format!("/tasks/{id}")).await.status, 404);
    let (claimed, holder) = claim(&s, &fixer, json!({})).await.unwrap();
    assert_eq!(
        (claimed["epoch"].as_u64(), claimed["attempts"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(claimed["holder"]["agent"], "agent:fixer");
    assert_eq!(holder.get(&format!("/tasks/{id}")).await.status, 200);
    let thread = holder.get(&format!("/threads/{id}")).await;
    assert_eq!(thread.status, 200, "{:?}", thread.body);
    assert_eq!(thread.body["messages"][0]["trusted"], true);
    assert_eq!(thread.body["messages"][0]["task"]["state"], "claimed");
    let reply = holder
        .post(
            "/channels/web/ci/messages",
            &json!({"text": "on it", "thread": id}),
        )
        .await;
    assert_eq!(reply.status, 201, "{:?}", reply.body);
    assert_eq!(reply.body["via"], json!(null));
    let root = holder
        .post("/channels/web/ci/messages", &json!({"text": "new"}))
        .await;
    assert_eq!(root.status, 404, "an attempt posts only in its own thread");

    let r = act(&holder, &id, "renew", json!({"spent_usd": 0.5})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert!(r.body["lease_until"].is_string());
    let r = act(&holder, &id, "complete", json!({"text": "fixed"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["state"], "completed");
    assert_eq!(r.body["outcome"]["by"], "agent:fixer");
    assert_eq!(r.body["spent_usd"], 0.5);
    assert_eq!(
        kinds(&ada, &id).await,
        ["task.created", "task.claimed", "task.completed"]
    );
}

#[tokio::test]
async fn a_stale_holder_is_refused_on_every_holder_route_and_on_replies() {
    let s = server(300).await;
    agent_of(&s, "fixer", "user:fixer-owner", &["user:ada"], 2).await;
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web", "agent:fixer").await;
    let other = create(&ada, "web", "agent:fixer").await;
    let fixer = s.caller("agent:fixer").await;
    let (_, old) = claim(&s, &fixer, json!({"id": id})).await.unwrap();
    let (_, mine) = claim(&s, &fixer, json!({"id": other})).await.unwrap();

    // A live token for one task cannot touch another's holder routes: it
    // cannot see that task, and when its agent can, it is not the holder.
    let r = act(&mine, &id, "complete", json!({"text": "not mine"})).await;
    assert_eq!(r.status, 404, "{:?}", r.body);
    s.grant("user:fixer-owner", Verb::Read, "channel:web").await;
    let r = act(&mine, &id, "complete", json!({"text": "not mine"})).await;
    assert_eq!((r.status, r.code()), (403, "forbidden"), "{:?}", r.body);

    let r = act(&ada, &id, "preempt", json!({"reason": "taking it back"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let (_, new) = claim(&s, &fixer, json!({"id": id})).await.unwrap();
    let routes = [
        ("renew", json!({})),
        ("complete", json!({"text": "x"})),
        ("fail", json!({"text": "x", "retry": true})),
        ("release", json!({})),
        ("pass", json!({"reason": "x"})),
        ("block", json!({"kind": "question", "text": "x"})),
        ("assign", json!({"to": "agent:fixer"})),
    ];
    for (action, body) in &routes {
        let r = act(&old, &id, action, body.clone()).await;
        assert_eq!(
            (r.status, r.code()),
            (409, "stale_claim"),
            "{action}: {:?}",
            r.body
        );
    }
    let reply = old
        .post(
            "/channels/web/messages",
            &json!({"text": "late", "thread": id}),
        )
        .await;
    assert_eq!((reply.status, reply.code()), (409, "stale_claim"));
    // The new claim is untouched by all that.
    let t = task(&ada, &id).await;
    assert_eq!(
        (t["state"].as_str(), t["epoch"].as_u64()),
        (Some("claimed"), Some(2))
    );
    assert_eq!(act(&new, &id, "renew", json!({})).await.status, 200);

    // Cancel ends the claim; the holder learns it on its next renewal.
    assert_eq!(act(&ada, &id, "cancel", json!({})).await.status, 200);
    let r = act(&new, &id, "renew", json!({})).await;
    assert_eq!((r.status, r.code()), (409, "stale_claim"));
}

#[tokio::test]
async fn an_attempt_token_manages_nothing_and_claims_nothing() {
    let s = server(300).await;
    agent_of(&s, "fixer", "user:fixer-owner", &["user:ada"], 1).await;
    // The owner manages web; the agent acts with the owner's rights,
    // except that no agent manages anything.
    s.grant("user:fixer-owner", Verb::Manage, "channel:web")
        .await;
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web", "agent:fixer").await;
    let fixer = s.caller("agent:fixer").await;
    let (_, holder) = claim(&s, &fixer, json!({})).await.unwrap();
    let grant = json!({"principal": "user:x", "verb": "read", "resource": "channel:web"});
    assert_eq!(
        s.caller("user:fixer-owner")
            .await
            .put("/grants", &grant)
            .await
            .status,
        200
    );
    assert_eq!(
        fixer.put("/grants", &grant).await.status,
        403,
        "its own key"
    );
    assert_eq!(holder.put("/grants", &grant).await.status, 403);
    assert_eq!(holder.post("/tasks/claim", &json!({})).await.status, 403);
    let decl = json!({"owner": "user:admin", "card": {"description": "x"}});
    assert_eq!(holder.put("/agents/fixer", &decl).await.status, 403);
    let r = act(&holder, &id, "cancel", json!({})).await;
    assert_eq!(
        r.status, 403,
        "its agent's owner's manage does not carry over"
    );
    // It has the owner's other rights: posting where the owner may.
    let r = holder
        .post("/channels/web/messages", &json!({"text": "hi"}))
        .await;
    assert_eq!(r.status, 201);
}

#[tokio::test]
async fn naming_an_agent_asks_whether_it_takes_that_task() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:bob"], 1).await;
    // It takes ada's tasks, and this one stays bob's whoever assigns it.
    agent(&s, "private", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let bob = poster(&s, "user:bob", "web").await;
    let r = bob
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "x", "for": "agent:private"}),
        )
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    // Anyone who may post may open a task to offers.
    let r = bob
        .post("/tasks", &json!({"channel": "web", "text": "x"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["assignee"], "agent:open");
    let id = r.body["id"].as_str().unwrap().to_owned();
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let r = act(&ada, &id, "assign", json!({"to": "agent:private"})).await;
    assert_eq!(r.status, 403, "private does not take bob's: {:?}", r.body);
    let r = act(
        &ada,
        &id,
        "assign",
        json!({"to": "agent:fixer", "reason": "build"}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        (r.body["assignee"].as_str(), r.body["state"].as_str()),
        (Some("agent:fixer"), Some("ready"))
    );
    // To "person" means the channel's person.
    let r = act(&ada, &id, "assign", json!({"to": "person"})).await;
    assert_eq!(r.code(), "conflict", "no person yet: {:?}", r.body);
    ada.put("/channels/web/settings", &json!({"person": "user:ada"}))
        .await;
    let r = act(&ada, &id, "assign", json!({"to": "person"})).await;
    assert_eq!(r.body["assignee"], "user:ada", "{:?}", r.body);
    // A person finishes without claiming.
    let r = act(&ada, &id, "complete", json!({"text": "done by hand"})).await;
    assert_eq!(r.body["state"], "completed", "{:?}", r.body);
}

#[tokio::test]
async fn a_pass_returns_a_named_task_to_its_author_who_decides_again() {
    let s = server(300).await;
    for a in ["fixer", "helper"] {
        agent(&s, a, &["user:ada"], 1).await;
    }
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web", "agent:fixer").await;
    let pass = async |who: &str| {
        let c = s.caller(who).await;
        let (_, h) = claim(&s, &c, json!({})).await.unwrap();
        let r = act(&h, &id, "pass", json!({"reason": "not mine"})).await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        r.body
    };
    let t = pass("agent:fixer").await;
    assert_eq!(
        (
            t["state"].as_str(),
            t["hold"]["kind"].as_str(),
            t["assignee"].as_str(),
            t["tried"].clone()
        ),
        (
            Some("blocked"),
            Some("returned"),
            Some("agent:open"),
            json!(["agent:fixer"])
        )
    );
    act(&ada, &id, "assign", json!({"to": "agent:helper"})).await;
    let t = pass("agent:helper").await;
    assert_eq!(t["tried"], json!(["agent:fixer", "agent:helper"]));
    // Unblocked, it is open to offers again as a new revision, and nobody
    // who passed is offered it.
    let r = act(&ada, &id, "unblock", json!({})).await;
    assert_eq!(
        (
            r.body["state"].as_str(),
            r.body["assignee"].as_str(),
            r.body["tried"].clone(),
            r.body["revision"].as_u64()
        ),
        (
            Some("ready"),
            Some("agent:open"),
            json!(["agent:fixer", "agent:helper"]),
            Some(3)
        )
    );
    let fixer = s.caller("agent:fixer").await;
    assert!(claim(&s, &fixer, json!({"id": id})).await.is_none());
}

#[tokio::test]
async fn needs_across_channels_ready_a_diamond_in_order() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 10).await;
    let ada = poster(&s, "user:ada", "proj").await;
    let make = async |channel: &str, needs: Vec<&String>| {
        let r = ada
            .post(
                "/tasks",
                &json!({"channel": channel, "text": "step", "for": "agent:fixer", "needs": needs}),
            )
            .await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        r.body["id"].as_str().unwrap().to_owned()
    };
    let a = make("proj/a", vec![]).await;
    let b = make("proj/b", vec![&a]).await;
    let c = make("proj/c", vec![&a]).await;
    let d = make("proj/a", vec![&b, &c]).await;
    for x in [&b, &c, &d] {
        assert_eq!(task(&ada, x).await["state"], "waiting");
    }
    let r = act(&ada, &a, "needs", json!({"needs": [d]})).await;
    assert_eq!(r.status, 400, "a cycle: {:?}", r.body);

    let fixer = s.caller("agent:fixer").await;
    let finish = async |id: &str| {
        let (_, h) = claim(&s, &fixer, json!({"id": id})).await.unwrap();
        assert_eq!(
            act(&h, id, "complete", json!({"text": "ok"})).await.status,
            200
        );
    };
    finish(&a).await;
    until(&ada, &b, 5, |t| t["state"] == "ready").await;
    until(&ada, &c, 5, |t| t["state"] == "ready").await;
    finish(&b).await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        task(&ada, &d).await["state"],
        "waiting",
        "c is not done yet"
    );
    finish(&c).await;
    until(&ada, &d, 5, |t| t["state"] == "ready").await;
    assert!(kinds(&ada, &d).await.contains(&"task.ready".to_owned()));
}

#[tokio::test]
async fn a_batch_names_its_own_needs_by_key_all_or_none() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let r = ada
        .post(
            "/tasks/batch",
            &json!({"channel": "web", "tasks": [
                {"key": "review", "text": "review", "for": "agent:fixer", "needs": [{"key": "fix"}]},
                {"key": "fix", "text": "fix", "for": "agent:fixer"},
            ]}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let tasks = r.body["tasks"].as_array().unwrap();
    assert_eq!(tasks[0]["needs"], json!([tasks[1]["id"]]));
    assert_eq!(
        (tasks[0]["state"].as_str(), tasks[1]["state"].as_str()),
        (Some("waiting"), Some("ready"))
    );
    let cycle = json!({"channel": "web", "tasks": [
        {"key": "a", "text": "a", "needs": [{"key": "b"}]},
        {"key": "b", "text": "b", "needs": [{"key": "a"}]},
    ]});
    assert_eq!(ada.post("/tasks/batch", &cycle).await.status, 400);
    let before = ada.get("/tasks?state=all").await.body["tasks"]
        .as_array()
        .unwrap()
        .len();
    let bad = json!({"channel": "web", "tasks": [
        {"text": "fine"}, {"text": "not fine", "for": "agent:takes-nothing"},
    ]});
    assert_eq!(ada.post("/tasks/batch", &bad).await.status, 403);
    let after = ada.get("/tasks?state=all").await.body["tasks"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(before, after, "none of a refused batch is made");
}

#[tokio::test]
async fn going_over_budget_on_renewal_is_a_refused_renewal() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "x", "for": "agent:fixer", "budget_usd": 1.0}),
        )
        .await;
    let id = r.body["id"].as_str().unwrap().to_owned();
    let fixer = s.caller("agent:fixer").await;
    let (_, h) = claim(&s, &fixer, json!({})).await.unwrap();
    assert_eq!(
        act(&h, &id, "renew", json!({"spent_usd": 0.6}))
            .await
            .status,
        200
    );
    let r = act(&h, &id, "renew", json!({"spent_usd": 1.2})).await;
    assert_eq!((r.status, r.code()), (409, "stale_claim"), "{:?}", r.body);
    assert_eq!(r.body["error"]["data"]["hold"]["kind"], "budget");
    let t = task(&ada, &id).await;
    assert_eq!(
        (t["state"].as_str(), t["spent_usd"].as_f64()),
        (Some("blocked"), Some(1.2))
    );
}

#[tokio::test]
async fn a_check_needs_a_session_of_the_agents_owner() {
    let s = server(300).await;
    agent_with(
        &s,
        "builder",
        json!({
            "owner": "user:admin", "card": {"description": "builds"}, "takes_from": ["user:ada"],
            "run": {"command": ["make"]},
        }),
    )
    .await;
    let ada = poster(&s, "user:ada", "web").await;
    let r = ada
        .post("/tasks", &json!({"channel": "web", "text": "x", "for": "agent:builder", "check": {"command": ["make", "test"]}}))
        .await;
    let id = r.body["id"].as_str().unwrap().to_owned();
    let other = s.caller("user:bob").await;
    let theirs = open_session(&other, &["agent:builder"]).await;
    let r = other
        .post(
            "/tasks/claim",
            &json!({"agents": ["agent:builder"], "session": theirs}),
        )
        .await;
    assert_eq!(r.status, 403, "not the owner's session: {:?}", r.body);
    // The agent itself may claim, but cannot run the check.
    let builder = s.caller("agent:builder").await;
    let (_, h) = claim(&s, &builder, json!({})).await.unwrap();
    let r = act(
        &h,
        &id,
        "complete",
        json!({"text": "x", "check": {"exit": 0}}),
    )
    .await;
    assert_eq!(r.code(), "conflict", "{:?}", r.body);
    act(&h, &id, "release", json!({})).await;

    let owner = s.admin().await;
    let session = open_session(&owner, &["agent:builder"]).await;
    let (t, h) = claim(
        &s,
        &owner,
        json!({"agents": ["agent:builder"], "session": session}),
    )
    .await
    .unwrap();
    assert_eq!(t["holder"]["via"], json!(session));
    assert_eq!(t["holder"]["account"], "user:admin");
    let r = act(
        &h,
        &id,
        "complete",
        json!({"text": "x", "check": {"exit": 1}}),
    )
    .await;
    assert_eq!(r.code(), "conflict");
    let r = act(
        &h,
        &id,
        "complete",
        json!({"text": "x", "check": {"exit": 0}}),
    )
    .await;
    assert_eq!(r.body["state"], "completed", "{:?}", r.body);
}

/// A session starts what the agent declares; an agent that claims for itself
/// runs by its own means, whatever its declaration says.
#[tokio::test]
async fn only_a_sessions_claim_starts_from_the_declared_harness_and_model() {
    let s = server(300).await;
    for (name, run) in [
        (
            "coder",
            json!({"harness": "claude-code", "model": "sonnet"}),
        ),
        ("maker", json!({"command": ["make"]})),
    ] {
        agent_with(
            &s,
            name,
            json!({"owner": "user:admin", "card": {"description": "x"},
                   "takes_from": ["user:ada"], "run": run}),
        )
        .await;
    }
    let ada = poster(&s, "user:ada", "web").await;
    let runner = s.admin().await;
    let session = open_session(&runner, &["agent:coder", "agent:maker"]).await;
    for (name, harness, model) in [
        ("coder", "claude-code", json!("sonnet")),
        ("maker", "command", json!(null)),
    ] {
        let who = format!("agent:{name}");
        let r = ada
            .post(
                "/tasks",
                &json!({"channel": "web", "text": "x", "for": who}),
            )
            .await;
        let id = r.body["id"].as_str().unwrap().to_owned();
        let (t, h) = claim(&s, &runner, json!({"agents": [who], "session": session}))
            .await
            .unwrap();
        assert_eq!(
            t["holder"]["ran"],
            json!({"harness": harness, "model": model, "reported": false})
        );
        act(&h, &id, "release", json!({})).await;
        let own = s.caller(&who).await;
        let (t, h) = claim(&s, &own, json!({})).await.unwrap();
        assert!(t["holder"].get("ran").is_none(), "{t}");
        act(&h, &id, "complete", json!({"text": "x"})).await;
    }
}

#[tokio::test]
async fn the_list_filters_and_pages() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let mut ids = vec![];
    for (i, ch) in ["web", "web/a", "web/a/b", "webhooks", "web"]
        .iter()
        .enumerate()
    {
        s.grant("user:ada", Verb::Manage, &format!("channel:{ch}"))
            .await;
        let r = ada
            .post(
                "/tasks",
                &json!({"channel": ch, "text": format!("task number{i} flaky test"),
                "for": if i % 2 == 0 { "agent:fixer" } else { "agent:open" },
                "labels": {"n": i.to_string()}}),
            )
            .await;
        ids.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let n = async |q: &str| {
        ada.get(&format!("/tasks?{q}")).await.body["tasks"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(n("under=web").await, 4, "webhooks is not under web");
    assert_eq!(n("under=web/a").await, 2);
    assert_eq!(n("assignee=agent:fixer").await, 3);
    assert_eq!(n("owner=user:ada&label=n=3").await, 1);
    assert_eq!(n("text=number2").await, 1);
    assert_eq!(n("text=flaky").await, 5);
    assert_eq!(n("state=ready").await, 5);
    assert_eq!(n("state=completed").await, 0);
    let page = ada.get("/tasks?limit=2").await.body;
    assert_eq!(
        page["tasks"][0]["id"].as_str(),
        Some(ids[4].as_str()),
        "newest first"
    );
    let next = page["next"].as_str().unwrap();
    let page2 = ada.get(&format!("/tasks?limit=2&after={next}")).await.body;
    assert_eq!(page2["tasks"][0]["id"].as_str(), Some(ids[2].as_str()));
    // Someone who reads only web/a sees only that.
    s.grant("user:cy", Verb::Read, "channel:web/a").await;
    s.grant("user:cy", Verb::Read, "channel:web/a/*").await;
    let cy = s.caller("user:cy").await;
    assert_eq!(
        cy.get("/tasks").await.body["tasks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(cy.get(&format!("/tasks/{}", ids[0])).await.status, 404);
}

/// The next attempt starts fresh and reads only the thread, so the words of
/// an action must be there: a question without its answer helps nobody.
#[tokio::test]
async fn the_words_of_an_action_are_in_the_thread_the_next_attempt_reads() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web", "agent:fixer").await;
    let fixer = s.caller("agent:fixer").await;
    let (_, first) = claim(&s, &fixer, json!({})).await.unwrap();
    let ask = json!({"kind": "question", "text": "which branch?"});
    assert_eq!(act(&first, &id, "block", ask.clone()).await.status, 200);
    // Its claim is over: the same words again are refused, and not posted.
    assert_eq!(act(&first, &id, "block", ask).await.code(), "stale_claim");
    let r = act(&ada, &id, "unblock", json!({"text": "main"})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);

    let (_, second) = claim(&s, &fixer, json!({})).await.unwrap();
    let thread = second.get(&format!("/threads/{id}")).await.body;
    let said: Vec<_> = thread["messages"].as_array().unwrap()[1..]
        .iter()
        .map(|m| {
            (
                m["author"].as_str(),
                m["text"].as_str(),
                m["trusted"] == true,
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            (Some("agent:fixer"), Some("which branch?"), true),
            (Some("user:ada"), Some("main"), true)
        ]
    );
    let r = act(&second, &id, "release", json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let n = ada.get(&format!("/threads/{id}")).await.body["messages"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(n, 3, "an action without words posts nothing");
}
