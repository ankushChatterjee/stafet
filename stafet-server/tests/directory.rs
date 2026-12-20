//! The directory: declarations, the `instruct` grants they write, who may
//! change them, and `online`.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_proto::Verb;
use stafet_testkit::TestCaller;

fn decl(owner: &str, takes_from: &[&str]) -> Value {
    json!({"owner": owner, "card": {"description": "fixes CI"}, "takes_from": takes_from})
}

async fn instructors(admin: &TestCaller, agent: &str) -> Vec<String> {
    let r = admin.get(&format!("/grants?resource=agent:{agent}")).await;
    let mut v: Vec<String> = r.body["grants"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|g| g["verb"] == "instruct")
        .map(|g| g["principal"].as_str().unwrap().to_owned())
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn takes_from_writes_its_grants_and_leaves_hand_written_ones() {
    let s = server(300).await;
    let admin = s.admin().await;
    s.grant("user:cy", Verb::Instruct, "agent:fixer").await;
    s.grant("user:ada", Verb::Instruct, "agent:fixer").await;
    let r = admin
        .put(
            "/agents/agent:fixer",
            &decl("team:web", &["user:ada", "user:bob", "agent:triage"]),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        (r.body["version"].as_u64(), r.body["online"].as_bool()),
        (Some(1), Some(false))
    );
    assert_eq!(
        instructors(&admin, "fixer").await,
        ["agent:triage", "user:ada", "user:bob", "user:cy"]
    );

    // Dropping ada and bob removes bob's grant, which the directory wrote,
    // and keeps ada's and cy's, which someone wrote by hand.
    let r = admin
        .put("/agents/fixer", &decl("team:web", &["agent:triage"]))
        .await;
    assert_eq!(r.body["version"], 2);
    assert_eq!(
        instructors(&admin, "fixer").await,
        ["agent:triage", "user:ada", "user:cy"]
    );
    // The same declaration again is no new version.
    let r = admin
        .put("/agents/fixer", &decl("team:web", &["agent:triage"]))
        .await;
    assert_eq!(r.body["version"], 2);

    // Removing ends every grant on the agent, hand-written ones too
    // (docs/09): registered again, it starts clean.
    assert_eq!(admin.delete("/agents/fixer", &json!({})).await.status, 200);
    assert!(instructors(&admin, "fixer").await.is_empty());
    assert_eq!(admin.get("/agents/fixer").await.status, 404);
    let r = admin.put("/agents/fixer", &decl("team:web", &[])).await;
    assert_eq!(r.body["version"], 3, "history outlives a removal");
    let ev = admin
        .events("cursor=0&kinds=agent.applied,agent.removed")
        .await;
    assert_eq!(
        ev.body["events"].as_array().unwrap().len(),
        4,
        "{:?}",
        ev.body
    );
}

#[tokio::test]
async fn only_the_owner_or_a_manager_changes_an_agent() {
    let s = server(300).await;
    let admin = s.admin().await;
    admin
        .put("/teams/web", &json!({"members": ["user:ada"]}))
        .await;
    admin
        .put(
            "/teams/ops",
            &json!({"members": ["user:mallory", "user:ada"]}),
        )
        .await;
    let ada = s.caller("user:ada").await;
    let mallory = s.caller("user:mallory").await;

    let r = mallory.put("/agents/fixer", &decl("team:web", &[])).await;
    assert_eq!(r.status, 403, "not of the owner it names");
    let r = ada
        .put("/agents/fixer", &decl("team:web", &["user:ada"]))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = mallory
        .put("/agents/fixer", &decl("team:ops", &["user:mallory"]))
        .await;
    assert_eq!(r.status, 403, "of the new owner, not the current one");
    assert_eq!(
        mallory.delete("/agents/fixer", &json!({})).await.status,
        403
    );
    let r = ada.put("/agents/fixer", &decl("team:ops", &[])).await;
    assert_eq!(r.body["owner"], "team:ops", "ada is of both");

    for bad in [
        json!({"owner": "agent:x", "card": {"description": "x"}}),
        json!({"owner": "team:web", "card": {"description": "x"}, "limits": {"concurrent": 0}}),
        json!({"owner": "team:web", "card": {"description": "x"}, "run": {"command": ["a"], "harness": "b"}}),
        json!({"owner": "team:web", "card": {"description": "x"}, "takes_from": ["runner:mbp"]}),
    ] {
        assert_eq!(admin.put("/agents/other", &bad).await.status, 400, "{bad}");
    }
    assert_eq!(
        admin
            .put("/agents/stafet", &decl("team:web", &[]))
            .await
            .status,
        400
    );
}

#[tokio::test]
async fn an_agent_is_online_while_it_polls_or_holds_a_claim() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 2).await;
    let admin = s.admin().await;
    let ada = poster(&s, "user:ada", "web").await;
    let online = async || {
        let a = admin.get("/agents/fixer").await.body;
        (
            a["online"].as_bool().unwrap(),
            a["claimed"].as_u64().unwrap(),
        )
    };
    assert_eq!(online().await, (false, 0));
    let fixer = s.caller("agent:fixer").await;
    assert!(claim(&s, &fixer, json!({})).await.is_none());
    assert_eq!(online().await, (true, 0));
    create(&ada, "web", "agent:fixer").await;
    let (t, _) = claim(&s, &fixer, json!({})).await.unwrap();
    assert_eq!(online().await, (true, 1));
    // The claim answers with the agent as the directory has it.
    let r = fixer.post("/tasks/claim", &json!({})).await;
    assert!(r.body["task"].is_null());
    assert!(t["id"].is_string());
    let list = admin.get("/agents").await.body;
    assert_eq!(list["agents"][0]["name"], "agent:fixer");
}
