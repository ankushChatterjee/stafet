//! Channels as the board enforces their settings, on a real server and
//! Postgres: who may start a thread or a task (`posters`), a description
//! that one change never clears by accident, and joining an agent, which is
//! a policy its owner writes.

mod common;

use common::*;
use serde_json::json;
use stafet_proto::Verb;

const ORCH: &str = "agent:orchestrator";
const WORKER: &str = "agent:worker";

/// `swarm` managed by `user:lead`, the orchestrator's owner: the
/// orchestrator posts there with lead's rights, and changes nothing (an
/// agent never manages), so lead changes the settings. A worker owned by
/// ada takes work from nobody yet.
async fn setup() -> (
    stafet_testkit::TestServer,
    stafet_testkit::TestCaller,
    stafet_testkit::TestCaller,
) {
    let s = server(300).await;
    for (name, owner) in [("orchestrator", "user:lead"), ("worker", "user:ada")] {
        agent_with(
            &s,
            name,
            json!({"owner": owner, "card": {"description": name}, "takes_from": [],
                   "limits": {"concurrent": 1}}),
        )
        .await;
    }
    s.grant("user:lead", Verb::Manage, "channel:swarm").await;
    s.grant("user:lead", Verb::Manage, "channel:swarm/*").await;
    // The worker's owner takes part: joining gives no right to read or post.
    s.grant("user:ada", Verb::Read, "channel:swarm").await;
    s.grant("user:ada", Verb::Read, "channel:swarm/*").await;
    s.grant("user:ada", Verb::Post, "channel:swarm").await;
    s.grant("user:ada", Verb::Post, "channel:swarm/*").await;
    let orch = s.caller(ORCH).await;
    let lead = s.caller("user:lead").await;
    (s, orch, lead)
}

async fn set(
    c: &stafet_testkit::TestCaller,
    channel: &str,
    body: serde_json::Value,
) -> stafet_testkit::Resp {
    c.put(&format!("/channels/{channel}/settings"), &body).await
}

async fn join(c: &stafet_testkit::TestCaller, channel: &str, agent: &str) -> stafet_testkit::Resp {
    c.post(
        &format!("/channels/{channel}/join"),
        &json!({"agent": agent}),
    )
    .await
}

#[tokio::test]
async fn only_posters_start_threads_and_tasks_and_others_reply() {
    let (s, orch, lead) = setup().await;
    let r = set(&lead, "swarm/acme", json!({"posters": [ORCH]})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["posters"], json!([ORCH]));

    // Ada manages the swarm's parent, and still may not start a thread
    // there: the setting holds whatever the grants say.
    let ada = poster(&s, "user:ada", "swarm").await;
    let root = ada
        .post("/channels/swarm/acme/messages", &json!({"text": "hi all"}))
        .await;
    assert_eq!(root.status, 403, "{:?}", root.body);
    let task = ada
        .post("/tasks", &json!({"channel": "swarm/acme", "text": "do it"}))
        .await;
    assert_eq!(task.status, 403, "{:?}", task.body);

    let r = orch
        .post(
            "/channels/swarm/acme/messages",
            &json!({"text": "the plan"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let plan = r.body["id"].as_str().unwrap().to_owned();
    let r = ada
        .post(
            "/channels/swarm/acme/messages",
            &json!({"text": "a question", "thread": plan}),
        )
        .await;
    assert_eq!(r.status, 201, "a reply is allowed: {:?}", r.body);

    // Below, the setting is inherited; elsewhere it does not reach.
    let r = ada
        .post("/channels/swarm/acme/docs/messages", &json!({"text": "x"}))
        .await;
    assert_eq!(r.status, 403);
    let r = ada
        .post("/channels/swarm/other/messages", &json!({"text": "x"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
}

/// An orchestrator outside the board (a coding agent, a job in the cloud)
/// signs in as a service account: it sets up its own channel, and is the
/// only one to start work there.
#[tokio::test]
async fn a_service_account_can_be_the_poster_of_a_channel_it_manages() {
    let (s, orch, _lead) = setup().await;
    s.grant("svc:shop-lead", Verb::Manage, "channel:swarm/*")
        .await;
    let svc = s.caller("svc:shop-lead").await;
    let r = set(&svc, "swarm/shop", json!({"posters": ["svc:shop-lead"]})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["posters"], json!(["svc:shop-lead"]));

    let plan = json!({"channel": "swarm/shop", "text": "build it"});
    let r = svc.post("/tasks", &plan).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let r = orch.post("/tasks", &plan).await;
    assert_eq!(r.status, 403, "{:?}", r.body);

    let r = set(&svc, "swarm/shop", json!({"posters": ["hook:ci"]})).await;
    assert_eq!(r.status, 400, "a hook starts no threads: {:?}", r.body);
}

#[tokio::test]
async fn changing_one_setting_never_clears_another_and_each_change_is_logged() {
    let (s, _orch, lead) = setup().await;
    set(&lead, "swarm/acme", json!({"posters": [ORCH]})).await;
    let r = set(
        &lead,
        "swarm/acme",
        json!({"description": "Build acme-cart v2."}),
    )
    .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        r.body["posters"],
        json!([ORCH]),
        "the description left them"
    );
    assert_eq!(r.body["description"], "Build acme-cart v2.");

    let r = set(&lead, "swarm/acme", json!({"posters": []})).await;
    assert_eq!(r.body["posters"], json!([]), "empty clears");
    assert_eq!(r.body["description"], "Build acme-cart v2.");

    let admin = s.admin().await;
    let set_events = all_events(&admin, "channel.settings_set").await;
    assert_eq!(set_events.len(), 3, "{set_events:?}");
    assert_eq!(set_events[1]["data"]["description"], "Build acme-cart v2.");
    assert_eq!(set_events[1]["actor"], "user:lead");

    // Only a manager changes them: posting there is not enough.
    let ada = s.caller("user:ada").await;
    assert_eq!(
        set(&ada, "swarm/acme", json!({"posters": []})).await.status,
        403
    );
}

#[tokio::test]
async fn a_joined_agent_takes_any_task_under_the_channel_and_its_policy_is_the_join() {
    let (s, orch, lead) = setup().await;
    set(&lead, "swarm/acme", json!({"posters": [ORCH]})).await;
    let worker = s.caller(WORKER).await;
    let ada = s.caller("user:ada").await;

    // Before: it takes only what its owner posts and starts, and the
    // refusal says what was considered.
    let named = json!({"channel": "swarm/acme/api", "text": "add coupons", "for": WORKER});
    let r = orch.post("/tasks", &named).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("builtin:own"),
        "{:?}",
        r.body
    );

    // The worker's owner joins it.
    let r = join(&ada, "swarm/acme", WORKER).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["agent"], WORKER);
    assert_eq!(r.body["by"], "user:ada");
    let policy = r.body["policy"].as_str().unwrap().to_owned();
    let again = join(&ada, "swarm/acme", WORKER).await;
    assert_eq!(
        again.body["policy"],
        policy.as_str(),
        "one join, one policy"
    );
    let p = ada.get(&format!("/policies/{policy}")).await;
    assert_eq!(p.body["written_by"], "user:ada", "{:?}", p.body);
    assert_eq!(p.body["kept_by"], "join:swarm/acme:agent:worker");
    assert_eq!(p.body["version"], 1);

    // Under the channel too, whoever wrote the task.
    let r = orch.post("/tasks", &named).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let (t, _) = claim(&s, &worker, json!({})).await.unwrap();
    assert_eq!(t["id"], r.body["id"]);

    // The channel's posters still say who starts threads: not the worker.
    let r = worker
        .post(
            "/channels/swarm/acme/messages",
            &json!({"text": "my own thread"}),
        )
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);

    let members = orch.get("/channels/swarm/acme/members").await;
    assert_eq!(members.body["members"].as_array().unwrap().len(), 1);
    // Retiring the policy ends the join.
    let r = ada.delete(&format!("/policies/{policy}"), &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let members = orch.get("/channels/swarm/acme/members").await;
    assert_eq!(members.body["members"], json!([]));
    assert_eq!(orch.post("/tasks", &named).await.status, 403);
    // The old table is not written.
    let n: i64 = sqlx::query_scalar("select count(*) from channel_members")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_join_is_the_owners_to_write_where_they_may_read() {
    let (s, orch, lead) = setup().await;
    let ada = s.caller("user:ada").await;
    let bo = s.caller("user:bo").await;

    // The channel's manager may not volunteer someone else's agent, nor may
    // an admin.
    for c in [&lead, &s.admin().await] {
        let r = join(c, "swarm/acme", WORKER).await;
        assert_eq!(r.status, 403, "{:?}", r.body);
        assert!(
            r.body["error"]["hint"].as_str().unwrap().contains("owner"),
            "{:?}",
            r.body
        );
    }
    // Who can't read the channel isn't told it exists; a reader is told why.
    assert_eq!(join(&bo, "swarm/acme", WORKER).await.status, 404);
    assert_eq!(join(&ada, "elsewhere", WORKER).await.status, 404);
    s.grant("user:bo", Verb::Read, "channel:swarm/*").await;
    // Reading what is below is enough to join at the top of it.
    for c in ["swarm/acme", "swarm"] {
        assert_eq!(join(&bo, c, WORKER).await.status, 403, "{c}");
    }
    // No agent joins anything: not itself, and not its orchestrator for it.
    let worker = s.caller(WORKER).await;
    for c in [&worker, &orch] {
        let r = join(c, "swarm/acme", WORKER).await;
        assert_eq!(r.status, 403, "{:?}", r.body);
        assert!(
            r.body["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("stafet join"),
            "{:?}",
            r.body
        );
    }
    assert_eq!(join(&ada, "swarm/acme", "agent:ghost").await.status, 404);
    assert_eq!(join(&ada, "swarm/acme", WORKER).await.status, 200);

    // Whoever manages the service account that owns an agent is its owner
    // for this.
    let r = s
        .admin()
        .await
        .put("/service-accounts/ci", &json!({"managers": ["user:ada"]}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    agent_of(&s, "builder", "svc:ci", &[], 1).await;
    assert_eq!(join(&lead, "swarm/acme", "agent:builder").await.status, 403);
    let r = join(&ada, "swarm/acme", "agent:builder").await;
    assert_eq!(r.status, 200, "{:?}", r.body);
}

#[tokio::test]
async fn the_join_setting_is_refused_and_changes_nothing() {
    let (_s, _orch, lead) = setup().await;
    for j in ["open", "closed"] {
        let r = set(
            &lead,
            "swarm/acme",
            json!({"join": j, "description": "changed"}),
        )
        .await;
        assert_eq!(r.status, 400, "{:?}", r.body);
        assert!(
            r.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("join is gone"),
            "{:?}",
            r.body
        );
    }
    let r = lead.get("/channels/swarm/acme/settings").await;
    assert_ne!(r.body["description"], "changed", "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ranker_follows_a_channel_made_after_it_started_with_no_grant() {
    let (s, orch, _lead) = setup().await;
    let ranker = s.caller("agent:ranker").await;
    let end = ranker.get("/events").await.body["cursor"]
        .as_str()
        .unwrap()
        .to_owned();
    // The orchestrator makes a new swarm channel and posts in it.
    let r = orch
        .post(
            "/channels/swarm/new/messages",
            &json!({"text": "first task"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();

    let r = ranker.events(&format!("cursor={end}")).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let seen = r.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["subject"] == id.as_str());
    assert!(seen, "the ranker sees the post: {:?}", r.body);
    // It reads; it does not post.
    let r = ranker
        .post("/channels/swarm/new/messages", &json!({"text": "no"}))
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn dispatch_is_gone_and_an_open_task_waits_for_its_offer() {
    let (s, orch, lead) = setup().await;
    set(&lead, "swarm/acme", json!({"posters": [ORCH]})).await;
    let ada = s.caller("user:ada").await;
    assert_eq!(join(&ada, "swarm/acme", WORKER).await.status, 200);

    // Every value is refused, with a way forward; nothing else changes.
    for d in ["queue", "offers"] {
        let r = set(&lead, "swarm/acme", json!({"dispatch": d})).await;
        assert_eq!(r.status, 400, "{:?}", r.body);
        assert!(
            r.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("dispatch is gone"),
            "{:?}",
            r.body
        );
        assert!(
            r.body["error"]["hint"]
                .as_str()
                .unwrap()
                .contains("sessions")
        );
    }
    let r = orch.get("/channels/swarm/acme/settings").await;
    assert_eq!(
        r.body["posters"],
        json!([ORCH]),
        "a refused put changed nothing"
    );
    assert!(r.body.get("dispatch").is_none(), "{:?}", r.body);

    // The one mode: nobody claims an open task until the ranker offers it,
    // and the ranker is told nothing of a queue.
    let body = json!({"channel": "swarm/acme", "text": "first"});
    let r = orch.post("/tasks", &body).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    let worker = s.caller(WORKER).await;
    assert!(claim(&s, &worker, json!({})).await.is_none());
    let ranker = s.caller("agent:ranker").await;
    let r = ranker.get(&format!("/route/tasks/{id}")).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert!(r.body.get("queue").is_none(), "{:?}", r.body);
    let r = ranker
        .put(
            &format!("/route/tasks/{id}/offers/1"),
            &json!({"order": [{"agent": WORKER, "score": 0.9}], "other": 0.0, "by": "test"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let (t, _) = claim(&s, &worker, json!({})).await.unwrap();
    assert_eq!(t["id"], id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_channel_sets_how_many_agents_a_task_is_first_offered_to() {
    let (s, orch, lead) = setup().await;
    let names: Vec<String> = (1..=8).map(|i| format!("w{i}")).collect();
    for n in &names {
        agent_with(
            &s,
            n,
            json!({"owner": "user:ada", "card": {"description": n}, "takes_from": [],
                   "limits": {"concurrent": 1}}),
        )
        .await;
    }
    set(&lead, "swarm/acme", json!({"posters": [ORCH]})).await;
    let ada = s.caller("user:ada").await;
    for n in &names {
        assert_eq!(
            join(&ada, "swarm/acme", &format!("agent:{n}")).await.status,
            200
        );
    }
    let ranker = s.caller("agent:ranker").await;
    // Eight workers a scorer cannot tell apart: wave 1 is as big as the
    // channel's cap allows.
    let first_wave = |text: &'static str| {
        let (orch, ranker, names) = (orch.clone(), ranker.clone(), names.clone());
        async move {
            let r = orch
                .post(
                    "/tasks",
                    &json!({"channel": "swarm/acme/sub", "text": text}),
                )
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
            let id = r.body["id"].as_str().unwrap().to_owned();
            let order: Vec<_> = names
                .iter()
                .map(|n| json!({"agent": format!("agent:{n}"), "score": 0.12}))
                .collect();
            let r = ranker
                .put(
                    &format!("/route/tasks/{id}/offers/1"),
                    &json!({"order": order, "other": 0.0, "by": "test"}),
                )
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
            r.body["offers"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|o| o["wave"] == 1)
                .count()
        }
    };
    let r = set(&lead, "swarm/acme", json!({})).await;
    assert_eq!(r.body["wave1_max"], 5, "the default: {:?}", r.body);
    assert_eq!(first_wave("a").await, 5);
    // Set on the parent, inherited below, other settings kept.
    let r = set(&lead, "swarm/acme", json!({"wave1_max": 2})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["wave1_max"], 2);
    assert_eq!(first_wave("b").await, 2);
    // A child sets its own.
    let r = set(&lead, "swarm/acme/sub", json!({"wave1_max": 7})).await;
    assert_eq!(r.body["wave1_max"], 7, "{:?}", r.body);
    assert_eq!(first_wave("c").await, 7);
    // Out of range is refused, and leaves the setting.
    for bad in [0, 51] {
        let r = set(&lead, "swarm/acme/sub", json!({"wave1_max": bad})).await;
        assert_eq!(r.status, 400, "{bad}: {:?}", r.body);
    }
    assert_eq!(first_wave("d").await, 7);
}
