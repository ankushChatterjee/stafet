//! Capacity: an agent holds as many claims as the slots of the sessions
//! that run it, held to its `limits.concurrent` cap when it sets one, and
//! ties between agents go to the one less loaded against its capacity.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_proto::Verb;
use stafet_testkit::{TestCaller, TestServer};

async fn pool_agent(s: &TestServer, name: &str, limits: Value) {
    agent_with(
        s,
        name,
        json!({"owner": "user:ada", "card": {"description": name},
               "takes_from": ["user:ada"], "limits": limits}),
    )
    .await;
}

async fn session(who: &TestCaller, agents: &[&str], slots: u32) -> String {
    let r = who
        .post(
            "/sessions",
            &json!({"agents": agents, "slots": slots, "labels": {}}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

/// A claim through `sid`: the task's id, or `None` when nothing was taken.
async fn take(who: &TestCaller, sid: &str, agent: &str) -> Option<String> {
    let r = who
        .post("/tasks/claim", &json!({"session": sid, "agents": [agent]}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body["task"]["id"].as_str().map(str::to_owned)
}

async fn facts(who: &TestCaller, agent: &str) -> (u64, u64, bool) {
    let a = who.get(&format!("/agents/{agent}")).await.body;
    (
        a["capacity"].as_u64().unwrap(),
        a["claimed"].as_u64().unwrap(),
        a["online"].as_bool().unwrap(),
    )
}

#[tokio::test]
async fn claims_stop_at_the_slots_of_the_live_sessions() {
    let s = server(300).await;
    pool_agent(&s, "pool", json!({})).await;
    let ada = poster(&s, "user:ada", "web").await;
    for _ in 0..4 {
        create(&ada, "web", "agent:pool").await;
    }
    // No session, no capacity: the agent is offline.
    assert_eq!(facts(&ada, "agent:pool").await, (0, 0, false));
    let one = session(&ada, &["agent:pool"], 2).await;
    assert_eq!(facts(&ada, "agent:pool").await, (2, 0, true));
    assert!(take(&ada, &one, "agent:pool").await.is_some());
    assert!(take(&ada, &one, "agent:pool").await.is_some());
    assert!(
        take(&ada, &one, "agent:pool").await.is_none(),
        "two slots, two claims"
    );
    // A second session adds its slots: capacity is their sum.
    let two = session(&ada, &["agent:pool"], 1).await;
    assert_eq!(facts(&ada, "agent:pool").await, (3, 2, true));
    assert!(take(&ada, &two, "agent:pool").await.is_some());
    assert!(take(&ada, &two, "agent:pool").await.is_none());
    assert_eq!(facts(&ada, "agent:pool").await, (3, 3, true));
}

#[tokio::test]
async fn a_session_that_is_not_seen_stops_counting() {
    let s = server(300).await;
    pool_agent(&s, "pool", json!({})).await;
    let ada = s.caller("user:ada").await;
    let sid = session(&ada, &["agent:pool"], 5).await;
    assert_eq!(facts(&ada, "agent:pool").await, (5, 0, true));
    // Unseen for longer than the timeout, by the database's clock; the
    // sweep may or may not have ended it yet, and either way it is not live.
    let uuid = uuid::Uuid::parse_str(sid.strip_prefix("ses_").unwrap()).unwrap();
    sqlx::query("update sessions set seen_at = now() - interval '300 seconds' where id = $1")
        .bind(uuid)
        .execute(s.ctx().pool())
        .await
        .unwrap();
    assert_eq!(facts(&ada, "agent:pool").await, (0, 0, false));
}

#[tokio::test]
async fn a_session_runs_several_agents_and_its_slots_count_for_each() {
    let s = server(300).await;
    pool_agent(&s, "left", json!({})).await;
    pool_agent(&s, "right", json!({})).await;
    let ada = s.caller("user:ada").await;
    session(&ada, &["agent:left", "agent:right"], 3).await;
    assert_eq!(facts(&ada, "agent:left").await.0, 3);
    assert_eq!(facts(&ada, "agent:right").await.0, 3);
}

#[tokio::test]
async fn a_cap_holds_an_agent_below_its_slots() {
    let s = server(300).await;
    pool_agent(&s, "capped", json!({"concurrent": 1})).await;
    let ada = poster(&s, "user:ada", "web").await;
    create(&ada, "web", "agent:capped").await;
    create(&ada, "web", "agent:capped").await;
    let sid = session(&ada, &["agent:capped"], 4).await;
    assert!(take(&ada, &sid, "agent:capped").await.is_some());
    assert!(
        take(&ada, &sid, "agent:capped").await.is_none(),
        "four slots, a cap of one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tie_goes_to_the_agent_less_loaded_against_its_capacity() {
    let s = server(300).await;
    for n in ["x", "y"] {
        pool_agent(&s, n, json!({})).await;
        s.grant("user:ada", Verb::Read, "channel:web").await;
    }
    let ada = poster(&s, "user:ada", "web").await;
    let sx = session(&ada, &["agent:x"], 1).await;
    let sy = session(&ada, &["agent:y"], 4).await;
    // One claim each: equal counts, but x is full and y has three slots left.
    create(&ada, "web", "agent:x").await;
    create(&ada, "web", "agent:y").await;
    assert!(take(&ada, &sx, "agent:x").await.is_some());
    assert!(take(&ada, &sy, "agent:y").await.is_some());
    let r = ada
        .put("/channels/web/settings", &json!({"wave1_max": 1}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = ada
        .post("/tasks", &json!({"channel": "web", "text": "open work"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    let ranker = s.caller("agent:ranker").await;
    // x is named first, and scored the same.
    let r = ranker
        .put(
            &format!("/route/tasks/{id}/offers/1"),
            &json!({"order": [{"agent": "agent:x", "score": 0.3},
                              {"agent": "agent:y", "score": 0.3}],
                    "other": 0.0, "by": "test"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let first: Vec<_> = r.body["offers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["wave"] == 1)
        .map(|o| o["agent"].as_str().unwrap())
        .collect();
    assert_eq!(first, ["agent:y"], "{:?}", r.body);
}

#[tokio::test]
async fn the_route_says_whether_each_candidate_is_busy_and_its_capacity() {
    let s = server(300).await;
    pool_agent(&s, "w", json!({})).await;
    s.grant("user:ada", Verb::Read, "channel:web").await;
    let ada = poster(&s, "user:ada", "web").await;
    let sid = session(&ada, &["agent:w"], 1).await;
    create(&ada, "web", "agent:w").await;
    assert!(take(&ada, &sid, "agent:w").await.is_some());
    let r = ada
        .post("/tasks", &json!({"channel": "web", "text": "more"}))
        .await;
    let id = r.body["id"].as_str().unwrap().to_owned();
    let ranker = s.caller("agent:ranker").await;
    let r = ranker.get(&format!("/route/tasks/{id}")).await;
    let c = &r.body["candidates"][0];
    assert_eq!(
        (
            c["agent"].as_str(),
            c["busy"].as_bool(),
            c["capacity"].as_u64()
        ),
        (Some("agent:w"), Some(true), Some(1)),
        "{:?}",
        r.body
    );
    assert_eq!(c["online"], true);
}

/// A machine set up once serves what its account registers afterwards.
#[tokio::test]
async fn a_session_by_pattern_takes_work_for_one_registered_while_it_waits() {
    let s = server(300).await;
    let ada = poster(&s, "user:ada", "web").await;
    let open = |b: Value| {
        let ada = &ada;
        async move { ada.post("/sessions", &b).await }
    };
    for bad in [json!([]), json!(["agent:web*"]), json!(["user:*"])] {
        assert_eq!(open(json!({"agents": bad, "slots": 2})).await.status, 400);
    }
    pool_agent(&s, "fixed", json!({})).await;
    let r = open(json!({"agents": ["agent:fixed", "agent:pool/*"], "slots": 2})).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["agents"], json!(["agent:fixed"]));
    assert_eq!(r.body["patterns"], json!(["agent:pool/*"]));
    let sid = r.body["id"].as_str().unwrap().to_owned();

    let waiting = tokio::spawn({
        let ada = s.caller("user:ada").await;
        let b = json!({"session": sid, "wait": 20});
        async move { ada.post("/tasks/claim", &b).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    pool_agent(&s, "pool/late", json!({})).await;
    assert_eq!(facts(&ada, "agent:pool/late").await, (2, 0, true));
    let task = create(&ada, "web", "agent:pool/late").await;
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("the waiting claim takes it")
        .unwrap();
    assert_eq!(
        got.body["agent"]["name"], "agent:pool/late",
        "{:?}",
        got.body
    );
    assert_eq!(got.body["task"]["id"], json!(task));

    // Ada's own, outside the pattern.
    pool_agent(&s, "other", json!({})).await;
    assert_eq!(facts(&ada, "agent:other").await, (0, 0, false));
    create(&ada, "web", "agent:other").await;

    // Another account's agent is no part of it, whatever its name.
    let theirs =
        json!({"owner": "user:bo", "card": {"description": "x"}, "takes_from": ["user:ada"]});
    agent_with(&s, "pool/theirs", theirs).await;
    assert_eq!(facts(&ada, "agent:pool/theirs").await, (0, 0, false));
    create(&ada, "web", "agent:pool/theirs").await;
    let none = ada.post("/tasks/claim", &json!({"session": sid})).await;
    assert_eq!(none.status, 200, "{:?}", none.body);
    assert!(none.body["task"].is_null(), "{:?}", none.body);
}
