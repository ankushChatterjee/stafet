//! Channels that come and go: closing one ends its work and lets nothing
//! new in. And the rate one ID may send at, which costs no other ID.

mod common;

use common::*;
use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

const DECL: &str = "agent:worker";

async fn worker(s: &TestServer) {
    agent(s, "worker", &["user:ada"], 9).await;
}

#[tokio::test]
async fn closing_a_channel_ends_its_work_and_nothing_elsewhere() {
    let s = server(300).await;
    worker(&s).await;
    let ada = poster(&s, "user:ada", "swarms").await;
    let (gone, below, other) = ("swarms/one", "swarms/one/deep", "swarms/two");
    let held = create(&ada, gone, DECL).await;
    let w = s.caller(DECL).await;
    let (t, attempt) = claim(&s, &w, json!({})).await.unwrap();
    assert_eq!(t["id"], held.as_str());
    let deep = create(&ada, below, DECL).await;
    let kept = create(&ada, other, DECL).await;

    // Posting there is not enough to close it.
    s.grant("user:bob", Verb::Post, "channel:swarms").await;
    s.grant("user:bob", Verb::Post, "channel:swarms/*").await;
    s.grant("user:bob", Verb::Read, "channel:swarms").await;
    s.grant("user:bob", Verb::Read, "channel:swarms/*").await;
    let bob = s.caller("user:bob").await;
    let close = json!({"under": true});
    let r = bob.post("/channels/swarms/one/close", &close).await;
    assert_eq!(r.status, 403, "{:?}", r.body);

    let r = ada.post("/channels/swarms/one/close", &close).await;
    assert_eq!((r.status, &r.body["canceling"]), (200, &json!(2)));
    for id in [&held, &deep] {
        let t = until(&ada, id, 5, |t| t["state"] == "canceled").await;
        assert_eq!(t["outcome"]["text"], "swarms/one was closed");
        // Work that is over does not come back while the channel is closed.
        assert_eq!(act(&ada, id, "reopen", json!({})).await.status, 409);
    }
    // The worker that held it is told to stop.
    let r = act(&attempt, &held, "complete", json!({"text": "done"})).await;
    assert_eq!(r.status, 409, "{:?}", r.body);
    assert_eq!(task(&ada, &kept).await["state"], "ready");

    let new = json!({"channel": below, "text": "more"});
    assert_eq!(bob.post("/tasks", &new).await.status, 409);
    let r = ada.put("/channels/swarms/one/settings", &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(bob.post("/tasks", &new).await.status, 201);
}

#[tokio::test]
async fn an_id_over_its_rate_waits_and_nobody_else_does() {
    let s = TestServer::start_custom(features(300), |c| {
        quick(c);
        (c.rate, c.rate_burst) = (5, 40);
    })
    .await;
    worker(&s).await;
    let ada = poster(&s, "user:ada", "web").await;
    create(&ada, "web", DECL).await;
    let w = s.caller(DECL).await;
    let (t, attempt) = claim(&s, &w, json!({})).await.unwrap();
    let id = t["id"].as_str().unwrap().to_owned();

    // The worker's agent goes wild with its attempt token.
    let mut refused = None;
    for _ in 0..80 {
        let r = attempt.get(&format!("/tasks/{id}")).await;
        if r.status != 200 {
            refused = Some(r);
            break;
        }
    }
    let r = refused.expect("refused past the burst");
    assert_eq!((r.status, &r.body["error"]["code"]), (429, &json!("busy")));
    // It keeps the work it holds, and others notice nothing.
    let r = act(&attempt, &id, "renew", json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(ada.get("/channels").await.status, 200);

    // A batch counts as the tasks in it.
    let tasks: Vec<_> = (0..60).map(|i| json!({"text": format!("{i}")})).collect();
    let r = ada
        .post("/tasks/batch", &json!({"channel": "web", "tasks": tasks}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(ada.get("/channels").await.status, 429);
}
