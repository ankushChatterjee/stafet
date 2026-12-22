//! Credentials in the store beside the board, as the board sees them: whose
//! a name is, which one an agent gets, and who is given a pass
//! (docs/07_secrets.md). No store runs here; `tests/vault.rs` has one.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_crypto::keyring::Keyring;
use stafet_proto::Verb;
use stafet_testkit::{TestCaller, TestServer};

async fn board() -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("master.key");
    std::fs::write(&key, Keyring::generate_text().unwrap().as_bytes()).unwrap();
    // Read once, as the server starts.
    TestServer::start_custom(features(300), |c| {
        quick(c);
        c.master_key_file = Some(key);
        c.vault_url = Some("http://store.invalid".into());
    })
    .await
}

async fn worker(s: &TestServer, name: &str, owner: &str) {
    agent_with(
        s,
        name,
        json!({"owner": owner, "card": {"description": name}, "takes_from": ["user:ada"],
               "run": {"command": ["work"], "secrets": ["GH"]}}),
    )
    .await;
    s.grant(owner, Verb::Read, "channel:web").await;
}

/// Keeps `GH` for `who` and answers its place in the store.
async fn keep(who: &TestCaller, shared_with: Value) -> String {
    let r = who
        .put(
            "/credentials/GH",
            &json!({"shared_with": shared_with, "limits": {"hosts": ["a.com"]}}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

async fn session(who: &TestCaller, agent: &str, fetches: bool) -> String {
    let r = who
        .post(
            "/sessions",
            &json!({"agents": [agent], "slots": 4, "labels": {}, "fetches": fetches}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

/// A task for `agent`, claimed through `sid`: what the claim answers.
async fn take(ada: &TestCaller, who: &TestCaller, sid: &str, agent: &str) -> Value {
    create(ada, "web", agent).await;
    let r = who
        .post("/tasks/claim", &json!({"session": sid, "agents": [agent]}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

fn ask(sid: &str, got: &Value) -> Value {
    json!({"session": sid, "task": got["task"]["id"],
           "epoch": got["task"]["holder"]["epoch"], "names": ["GH"]})
}

/// The place in the store a claim of `agent` is given for `GH`, or none if
/// it cannot claim.
async fn given(ada: &TestCaller, who: &TestCaller, agent: &str) -> Option<String> {
    let sid = session(who, agent, true).await;
    let got = take(ada, who, &sid, agent).await;
    if got["task"].is_null() {
        return None;
    }
    let r = who.post("/credentials/passes", &ask(&sid, &got)).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    Some(
        r.body["passes"][0]["pass"]["id"]
            .as_str()
            .unwrap()
            .to_owned(),
    )
}

#[tokio::test]
async fn two_accounts_keep_one_name_and_each_agent_gets_its_owners() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    let bob = s.caller("user:bob").await;
    worker(&s, "a", "user:ada").await;
    worker(&s, "b", "user:bob").await;
    let hers = keep(&ada, json!([])).await;
    // Even one shared with him gives way to his own.
    keep(&ada, json!(["user:bob"])).await;
    let his = keep(&bob, json!([])).await;
    assert_ne!(hers, his);
    assert_eq!(given(&ada, &ada, "agent:a").await, Some(hers.clone()));
    assert_eq!(given(&ada, &bob, "agent:b").await, Some(his));

    let r = bob.delete("/credentials/GH", &json!({})).await;
    assert_eq!(r.status, 204, "{:?}", r.body);
    assert_eq!(given(&ada, &bob, "agent:b").await, Some(hers));
}

#[tokio::test]
async fn two_shared_ones_of_one_name_give_an_agent_neither() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    let bob = s.caller("user:bob").await;
    let eve = s.caller("user:eve").await;
    worker(&s, "b", "user:bob").await;
    let hers = keep(&ada, json!(["agent:b"])).await;
    assert_eq!(given(&ada, &bob, "agent:b").await, Some(hers));
    keep(&eve, json!(["user:bob"])).await;
    assert_eq!(given(&ada, &bob, "agent:b").await, None);
    // The runner reads which one each agent gets from the list.
    let all = bob.get("/credentials").await.body;
    assert_eq!(all["credentials"], json!([]), "{all:?}");
    let own = keep(&bob, json!([])).await;
    let all = bob.get("/credentials").await.body;
    assert_eq!(all["credentials"][0]["used_by"], json!(["agent:b"]));
    assert_eq!(given(&ada, &bob, "agent:b").await, Some(own));
}

#[tokio::test]
async fn only_the_account_that_holds_the_claim_gets_a_pass() {
    let s = board().await;
    let ada = poster(&s, "user:ada", "web").await;
    let bob = s.caller("user:bob").await;
    worker(&s, "a", "user:ada").await;
    keep(&ada, json!([])).await;
    // A runner that cannot keep a value from its agents is given no claim.
    let open = session(&ada, "agent:a", false).await;
    assert!(take(&ada, &ada, &open, "agent:a").await["task"].is_null());

    let sid = session(&ada, "agent:a", true).await;
    let got = take(&ada, &ada, &sid, "agent:a").await;
    let q = ask(&sid, &got);
    assert_eq!(ada.post("/credentials/passes", &q).await.status, 200);
    assert_eq!(bob.post("/credentials/passes", &q).await.status, 404);
    let token = got["token"].as_str().unwrap().to_owned();
    let agent = ada.with_token("agent:a".parse().unwrap(), token);
    assert_eq!(agent.post("/credentials/passes", &q).await.status, 403);
    assert_eq!(agent.put("/credentials/GH", &json!({})).await.status, 403);
    // Hers to use, but not what this agent says it needs.
    let r = ada
        .put("/credentials/NPM", &json!({"limits": {"hosts": ["a.com"]}}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let mut undeclared = q.clone();
    undeclared["names"] = json!(["NPM"]);
    let r = ada.post("/credentials/passes", &undeclared).await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let mut old = q.clone();
    old["epoch"] = json!(0);
    let r = ada.post("/credentials/passes", &old).await;
    assert_eq!(r.code(), "stale_claim", "{:?}", r.body);

    let id = got["task"]["id"].as_str().unwrap();
    let r = agent
        .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = ada.post("/credentials/passes", &q).await;
    assert_eq!(r.code(), "stale_claim", "{:?}", r.body);
}

#[tokio::test]
async fn an_account_keeps_for_itself_and_the_service_accounts_it_manages() {
    let s = board().await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let admin = s.admin().await;
    keep(&ada, json!([])).await;
    let body = json!({"limits": {"hosts": ["a.com"]}});
    let r = admin
        .put("/service-accounts/ci", &json!({"managers": ["user:ada"]}))
        .await;
    assert!(r.status < 300, "{:?}", r.body);
    for (who, owner, status) in [
        (&ada, "svc:ci", 200),
        (&bob, "svc:ci", 404),
        (&ada, "svc:none", 404),
        // An agent acts with its owner's: nobody puts one in their hands.
        (&admin, "user:ada", 404),
    ] {
        let r = who
            .put(&format!("/credentials/GH?owner={owner}"), &body)
            .await;
        assert_eq!(r.status, status, "{owner}: {:?}", r.body);
    }
    let gone = |who: &TestCaller| {
        let who = who.clone();
        async move {
            who.delete("/credentials/GH?owner=user:ada", &json!({}))
                .await
                .status
        }
    };
    assert_eq!(gone(&bob).await, 404);
    assert_eq!(gone(&admin).await, 204);

    // Shared only with what there is, and ended with what it was for.
    for p in ["agent:none", "svc:none", "team:none"] {
        let r = ada
            .put(
                "/credentials/GH",
                &json!({"shared_with": [p], "limits": {"hosts": ["a.com"]}}),
            )
            .await;
        assert_eq!(r.status, 404, "{p}: {:?}", r.body);
    }
    keep(&ada, json!(["svc:ci"])).await;
    let r = admin.delete("/service-accounts/ci", &json!({})).await;
    assert_eq!(r.status, 204, "{:?}", r.body);
    let all = admin.get("/credentials").await.body;
    let all = all["credentials"].as_array().unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0]["owner"], "user:ada");
    assert_eq!(all[0]["shared_with"], json!([]));
}
