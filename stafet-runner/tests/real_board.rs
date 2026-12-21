//! What a stopping runner relies on from a real board: a claim long-poll
//! it walks away from claims nothing afterwards, so the task stays ready
//! for the next runner rather than waiting out a lease.

use std::time::Duration;

use reqwest::Method;
use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_claim_wait_claims_nothing() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/agents/fixer",
            &json!({"owner": "user:admin", "card": {"description": "fixes"},
                "takes_from": ["user:ada"], "limits": {"concurrent": 1}}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = s.caller("user:ada").await;
    let fixer = s.caller("agent:fixer").await;

    // The runner stops 300 ms into a 10 s wait and drops the request.
    let waiting = fixer
        .request(Method::POST, "/tasks/claim")
        .json(&json!({"wait": 10}))
        .timeout(Duration::from_millis(300))
        .send()
        .await;
    assert!(waiting.is_err_and(|e| e.is_timeout()));
    tokio::time::sleep(Duration::from_millis(200)).await;

    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "fix it", "for": "agent:fixer"}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let t = ada.get(&format!("/tasks/{id}")).await;
    assert_eq!(t.body["state"], "ready", "{:?}", t.body);
    let c = fixer.post("/tasks/claim", &json!({})).await;
    assert_eq!(c.body["task"]["id"], id.as_str(), "{:?}", c.body);
}
