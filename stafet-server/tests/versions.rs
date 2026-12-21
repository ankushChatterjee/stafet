//! Versions of an agent's declaration: a digest over its canonical form,
//! rollback as a new version, history that only grows, and a claim that
//! records the version it started with.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_testkit::TestCaller;

fn decl(about: &str) -> Value {
    json!({"owner": "user:admin", "card": {"description": about},
           "takes_from": ["user:ada"], "limits": {"concurrent": 2}})
}

async fn put(c: &TestCaller, d: &Value) -> Value {
    let r = c.put("/agents/fixer", d).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

async fn versions(c: &TestCaller) -> Vec<Value> {
    let r = c.get("/agent-versions/fixer").await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body["versions"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_digest_follows_the_declaration_not_how_it_was_written() {
    let s = server(300).await;
    let admin = s.admin().await;
    let v1 = put(&admin, &decl("one")).await;
    let digest = v1["digest"].as_str().unwrap().to_owned();
    assert!(
        digest.starts_with("sha256:") && digest.len() == 71,
        "{digest}"
    );
    // The same declaration with every object's fields in another order.
    let reordered = json!({"limits": {"concurrent": 2}, "takes_from": ["user:ada"],
                           "card": {"description": "one"}, "owner": "user:admin"});
    let again = put(&admin, &reordered).await;
    assert_eq!(
        (again["version"].as_u64(), again["digest"].as_str()),
        (Some(1), Some(digest.as_str()))
    );
    assert_eq!(
        versions(&admin).await.len(),
        1,
        "an identical declaration is no new version"
    );
    // A change is a new version with its own digest.
    let v2 = put(&admin, &decl("two")).await;
    assert_eq!(v2["version"], 2);
    assert_ne!(v2["digest"], v1["digest"]);
    // The pin is part of the declaration: a new commit is a new version.
    let mut pinned = decl("two");
    pinned["source"] = json!({"repo": "r", "commit": "aaaa", "path": ".", "sha256": "00"});
    let v3 = put(&admin, &pinned).await;
    pinned["source"]["commit"] = json!("bbbb");
    let v4 = put(&admin, &pinned).await;
    assert_eq!(
        (v3["version"].as_u64(), v4["version"].as_u64()),
        (Some(3), Some(4))
    );
    assert_ne!(v3["digest"], v4["digest"]);
}

#[tokio::test]
async fn a_rollback_copies_an_earlier_declaration_back_as_a_new_version() {
    let s = server(300).await;
    let admin = s.admin().await;
    let v1 = put(&admin, &decl("one")).await;
    put(&admin, &decl("two")).await;
    let v3 = put(&admin, &decl("three")).await;
    assert_eq!(v3["version"], 3);

    // By default: the version before the current one.
    let r = admin.post("/agent-rollbacks/fixer", &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["version"], 4);
    assert_eq!(r.body["card"]["description"], "two");
    // `to` names one.
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"to": 1}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["version"], 5);
    assert_eq!(
        r.body["digest"], v1["digest"],
        "the same declaration, the same digest"
    );

    let all = versions(&admin).await;
    let numbers: Vec<_> = all.iter().map(|v| v["version"].as_u64().unwrap()).collect();
    assert_eq!(numbers, [5, 4, 3, 2, 1], "newest first, and nothing lost");
    assert_eq!(all[0]["rolled_back_to"], 1);
    assert_eq!(all[1]["rolled_back_to"], 2);
    assert!(all[2].get("rolled_back_to").is_none());
    assert_eq!(all[0]["by"], "user:admin");
    assert!(all[0]["at"].is_string());

    // Version 5 is version 1's declaration: rolling back to 1 is no change.
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"to": 1}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["version"], 5);
    assert_eq!(
        versions(&admin).await.len(),
        5,
        "history grew only by a change"
    );
    // To the current number, to one that is not there: refused.
    for to in [5, 99, 0] {
        let r = admin
            .post("/agent-rollbacks/fixer", &json!({"to": to}))
            .await;
        assert_eq!(r.status, 400, "{to}: {:?}", r.body);
    }
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"to": 3}))
        .await;
    assert_eq!(r.body["version"], 6);
    assert_eq!(r.body["card"]["description"], "three");
}

#[tokio::test]
async fn a_rollback_to_the_declaration_in_force_changes_nothing() {
    let s = server(300).await;
    let admin = s.admin().await;
    put(&admin, &decl("one")).await;
    put(&admin, &decl("two")).await;
    // Version 3 is version 1's declaration again; the agent is at 3.
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"to": 1}))
        .await;
    assert_eq!(r.body["version"], 3);
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"to": 1}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["version"], 3, "already that declaration");
    assert_eq!(versions(&admin).await.len(), 3);
}

#[tokio::test]
async fn only_whoever_could_apply_it_rolls_it_back() {
    let s = server(300).await;
    let admin = s.admin().await;
    put(&admin, &decl("one")).await;
    put(&admin, &decl("two")).await;
    let bob = s.caller("user:bob").await;
    let r = bob.post("/agent-rollbacks/fixer", &json!({})).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert_eq!(versions(&admin).await.len(), 2);
    let r = admin.post("/agent-rollbacks/nobody", &json!({})).await;
    assert_eq!(r.status, 404, "{:?}", r.body);
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"before": 1}))
        .await;
    assert_eq!(r.status, 400, "a typo is refused: {:?}", r.body);
    // The history of a removed agent stays readable; there is nothing to roll back.
    assert_eq!(admin.delete("/agents/fixer", &json!({})).await.status, 200);
    assert_eq!(versions(&admin).await.len(), 2);
    let r = admin.post("/agent-rollbacks/fixer", &json!({})).await;
    assert_eq!(r.status, 404, "{:?}", r.body);
    // Applied again, it continues the count.
    assert_eq!(put(&admin, &decl("again")).await["version"], 3);
}

#[tokio::test]
async fn a_claim_records_the_version_it_started_with_and_keeps_it() {
    let s = server(300).await;
    let admin = s.admin().await;
    let ada = poster(&s, "user:ada", "web").await;
    let v1 = put(&admin, &decl("one")).await;
    let first = create(&ada, "web", "agent:fixer").await;
    let fixer = s.caller("agent:fixer").await;
    let r = fixer.post("/tasks/claim", &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    // The claim carries the declaration it started on.
    assert_eq!(r.body["agent"]["version"], 1);
    assert_eq!(r.body["agent"]["digest"], v1["digest"]);
    assert_eq!(r.body["agent"]["card"]["description"], "one");
    assert_eq!(r.body["task"]["holder"]["version"], 1);
    assert_eq!(r.body["task"]["holder"]["digest"], v1["digest"]);

    // A new version meanwhile changes neither the claim nor its task.
    let v2 = put(&admin, &decl("two")).await;
    let held = admin.get(&format!("/tasks/{first}")).await.body;
    assert_eq!(held["holder"]["version"], 1);
    assert_eq!(held["holder"]["digest"], v1["digest"]);
    // The next claim starts on the new one.
    let second = create(&ada, "web", "agent:fixer").await;
    let r = fixer.post("/tasks/claim", &json!({})).await;
    assert_eq!(r.body["task"]["id"], second.as_str(), "{:?}", r.body);
    assert_eq!(r.body["agent"]["version"], 2);
    assert_eq!(r.body["agent"]["digest"], v2["digest"]);
    assert_eq!(r.body["task"]["holder"]["version"], 2);
}

#[tokio::test]
async fn a_version_from_before_digests_were_stored_gets_its_digest_when_read() {
    let s = server(300).await;
    let admin = s.admin().await;
    let v1 = put(&admin, &decl("one")).await;
    put(&admin, &decl("two")).await;
    sqlx::query("update agent_versions set digest = null where name = 'agent:fixer'")
        .execute(s.ctx().pool())
        .await
        .unwrap();
    let all = versions(&admin).await;
    assert_eq!(all[1]["digest"], v1["digest"], "{all:?}");
    assert!(all[0]["digest"].as_str().unwrap().starts_with("sha256:"));
    // A rollback onto a row without one still compares by declaration.
    let r = admin
        .post("/agent-rollbacks/fixer", &json!({"to": 1}))
        .await;
    assert_eq!(r.body["version"], 3);
    assert_eq!(r.body["digest"], v1["digest"]);
}
