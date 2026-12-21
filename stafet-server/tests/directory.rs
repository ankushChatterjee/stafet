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
            &decl("user:admin", &["user:ada", "user:bob", "agent:triage"]),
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
        .put("/agents/fixer", &decl("user:admin", &["agent:triage"]))
        .await;
    assert_eq!(r.body["version"], 2);
    assert_eq!(
        instructors(&admin, "fixer").await,
        ["agent:triage", "user:ada", "user:cy"]
    );
    // The same declaration again is no new version.
    let r = admin
        .put("/agents/fixer", &decl("user:admin", &["agent:triage"]))
        .await;
    assert_eq!(r.body["version"], 2);

    // Removing ends every grant on the agent, hand-written ones too
    // (docs/09): registered again, it starts clean.
    assert_eq!(admin.delete("/agents/fixer", &json!({})).await.status, 200);
    assert!(instructors(&admin, "fixer").await.is_empty());
    assert_eq!(admin.get("/agents/fixer").await.status, 404);
    let r = admin.put("/agents/fixer", &decl("user:admin", &[])).await;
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
async fn only_the_owner_account_or_its_manager_changes_an_agent() {
    let s = server(300).await;
    let admin = s.admin().await;
    let made = admin
        .put("/service-accounts/ci", &json!({"managers": ["user:ada"]}))
        .await;
    assert_eq!(made.status, 201, "{:?}", made.body);
    let ada = s.caller("user:ada").await;
    let mallory = s.caller("user:mallory").await;

    let r = mallory.put("/agents/fixer", &decl("user:ada", &[])).await;
    assert_eq!(r.status, 403, "not the account it names");
    let r = ada
        .put("/agents/fixer", &decl("user:ada", &["user:ada"]))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = mallory
        .put("/agents/fixer", &decl("user:mallory", &["user:mallory"]))
        .await;
    assert_eq!(r.status, 403, "of the new owner, not the current one");
    assert_eq!(
        mallory.delete("/agents/fixer", &json!({})).await.status,
        403
    );
    let r = mallory.put("/agents/fixer", &decl("svc:ci", &[])).await;
    assert_eq!(r.status, 403, "mallory does not manage svc:ci");
    let r = ada.put("/agents/fixer", &decl("svc:ci", &[])).await;
    assert_eq!(r.body["owner"], "svc:ci", "ada manages it");
    assert_eq!(
        mallory.delete("/agents/fixer", &json!({})).await.status,
        403
    );
    assert_eq!(ada.delete("/agents/fixer", &json!({})).await.status, 200);

    for bad in [
        json!({"owner": "agent:x", "card": {"description": "x"}}),
        json!({"owner": "team:web", "card": {"description": "x"}}),
        json!({"owner": "user:admin", "card": {"description": "x"}, "limits": {"concurrent": 0}}),
        json!({"owner": "user:admin", "card": {"description": "x"}, "run": {"command": ["a"], "harness": "b"}}),
        json!({"owner": "user:admin", "card": {"description": "x"}, "takes_from": ["runner:mbp"]}),
        json!({"owner": "user:admin", "card": {"description": "x"},
               "run": {"command": ["a"], "runs_on": {"pool": "gpu"}}}),
    ] {
        assert_eq!(admin.put("/agents/other", &bad).await.status, 400, "{bad}");
    }
    assert_eq!(
        admin
            .put("/agents/stafet", &decl("user:admin", &[]))
            .await
            .status,
        400
    );
}

/// An agent a team owned before the identity rework keeps its row; a member
/// of the team re-applies it under an account, and nobody else may.
#[tokio::test]
async fn a_team_owned_agent_is_taken_over_under_an_account() {
    let s = server(300).await;
    let admin = s.admin().await;
    admin
        .put("/teams/web", &json!({"members": ["user:ada"]}))
        .await;
    admin.put("/agents/legacy", &decl("user:admin", &[])).await;
    sqlx::query(
        "update agents set owner = 'team:web', decl = jsonb_set(decl, '{owner}', '\"team:web\"')",
    )
    .execute(s.ctx().pool())
    .await
    .unwrap();
    let mallory = s.caller("user:mallory").await;
    let ada = s.caller("user:ada").await;
    let r = mallory
        .put("/agents/legacy", &decl("user:mallory", &[]))
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let r = ada.put("/agents/legacy", &decl("user:ada", &[])).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["owner"], "user:ada");
}

#[tokio::test]
async fn an_agent_is_online_while_a_live_session_runs_it_or_it_holds_a_claim() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 2).await;
    let admin = s.admin().await;
    let ada = poster(&s, "user:ada", "web").await;
    let state = async || {
        let a = admin.get("/agents/fixer").await.body;
        (
            a["online"].as_bool().unwrap(),
            a["claimed"].as_u64().unwrap(),
            a["capacity"].as_u64().unwrap(),
        )
    };
    assert_eq!(state().await, (false, 0, 0));
    // Asking for work is not enough: only a session says someone runs it.
    let fixer = s.caller("agent:fixer").await;
    assert!(claim(&s, &fixer, json!({})).await.is_none());
    assert_eq!(state().await, (false, 0, 0));
    let r = admin
        .post(
            "/sessions",
            &json!({"agents": ["agent:fixer"], "slots": 3, "labels": {}}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let sid = r.body["id"].as_str().unwrap().to_owned();
    assert_eq!(state().await, (true, 0, 3));
    let list = admin.get("/agents").await.body;
    assert_eq!(list["agents"][0]["name"], "agent:fixer");
    assert_eq!(list["agents"][0]["capacity"], 3);
    assert_eq!(
        admin
            .delete(&format!("/sessions/{sid}"), &json!({}))
            .await
            .status,
        204
    );
    assert_eq!(
        state().await,
        (false, 0, 0),
        "an ended session counts for nothing"
    );
    // A live claim keeps it online while it works.
    create(&ada, "web", "agent:fixer").await;
    let _held = claim(&s, &fixer, json!({})).await.unwrap();
    assert_eq!(state().await, (true, 1, 0));
}
