//! The directory: declarations, the policy their
//! `takes_from` is, who may change them, and
//! `online`.

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_testkit::TestCaller;

fn decl(owner: &str, takes_from: &[&str]) -> Value {
    json!({"owner": owner, "card": {"description": "fixes CI"}, "takes_from": takes_from})
}

/// The live policy that is `agent`'s `takes_from`: its ID, version, writer
/// and source.
async fn takes(admin: &TestCaller, agent: &str) -> Option<(String, u64, String, String)> {
    let r = admin.get("/policies").await;
    let key = format!("takes_from:agent:{agent}");
    let mut v: Vec<_> = r.body["policies"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kept_by"] == key.as_str())
        .map(|p| {
            (
                p["id"].as_str().unwrap().to_owned(),
                p["version"].as_u64().unwrap(),
                p["written_by"].as_str().unwrap().to_owned(),
                p["source"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(v.len() < 2, "{v:?}");
    v.pop()
}

#[tokio::test]
async fn takes_from_is_one_policy_of_the_owners_and_leaves_hand_written_ones() {
    let s = server(300).await;
    let admin = s.admin().await;
    let ada = s.caller("user:ada").await;
    let p = |l: &[&str]| l.iter().map(|p| p.parse().unwrap()).collect::<Vec<_>>();
    let me = "agent:fixer".parse().unwrap();
    let r = ada
        .put(
            "/agents/agent:fixer",
            &decl("user:ada", &["user:bob", "agent:triage"]),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(
        (r.body["version"].as_u64(), r.body["online"].as_bool()),
        (Some(1), Some(false))
    );
    let (id, version, by, source) = takes(&admin, "fixer").await.unwrap();
    assert_eq!((version, by.as_str()), (1, "user:ada"));
    assert_eq!(
        source,
        stafet_policy::takes_from_policy(&me, &p(&["user:bob", "agent:triage"])).unwrap()
    );
    // One written by hand is not the shorthand's to touch.
    let by_hand = stafet_policy::takes_from_policy(&me, &p(&["user:cy"])).unwrap();
    let r = ada.post("/policies", &json!({"source": by_hand})).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let hand = r.body["id"].as_str().unwrap().to_owned();

    // Another list is the same policy's next version.
    let r = ada
        .put("/agents/fixer", &decl("user:ada", &["agent:triage"]))
        .await;
    assert_eq!(r.body["version"], 2);
    let (again, version, _, source) = takes(&admin, "fixer").await.unwrap();
    assert_eq!((&again, version), (&id, 2));
    assert!(!source.contains("bob"), "{source}");
    // The same declaration again is no new version of either.
    let r = ada
        .put("/agents/fixer", &decl("user:ada", &["agent:triage"]))
        .await;
    assert_eq!(r.body["version"], 2);
    assert_eq!(takes(&admin, "fixer").await.unwrap().1, 2);
    // Retired by hand, it is written again when the same list is applied.
    let r = ada.delete(&format!("/policies/{id}"), &json!({})).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert!(takes(&admin, "fixer").await.is_none());
    ada.put("/agents/fixer", &decl("user:ada", &["agent:triage"]))
        .await;
    assert_ne!(takes(&admin, "fixer").await.unwrap().0, id);
    // An empty list ends it.
    ada.put("/agents/fixer", &decl("user:ada", &[])).await;
    assert!(takes(&admin, "fixer").await.is_none());
    let live = |id: String| {
        let admin = admin.clone();
        async move { admin.get(&format!("/policies/{id}")).await.body["retired_at"].is_null() }
    };
    assert!(live(hand.clone()).await);
    // `everyone` is not a list: it has no `Principal` a policy may name.
    let r = ada
        .put("/agents/fixer", &decl("user:ada", &["everyone"]))
        .await;
    assert_eq!(r.status, 400, "{:?}", r.body);
    assert!(r.body["error"]["hint"].is_string(), "{:?}", r.body);
    // No grant is written.
    let n: i64 = sqlx::query_scalar("select count(*) from grants where verb = 'instruct'")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert_eq!(n, 0);

    // Removing ends every policy that is about the agent alone, hand-written
    // ones too (docs/09): registered again, it starts clean.
    assert_eq!(ada.delete("/agents/fixer", &json!({})).await.status, 200);
    assert!(!live(hand).await);
    assert_eq!(admin.get("/agents/fixer").await.status, 404);
    let r = ada.put("/agents/fixer", &decl("user:ada", &[])).await;
    assert_eq!(r.body["version"], 4, "history outlives a removal");
    let ev = admin
        .events("cursor=0&kinds=agent.applied,agent.removed")
        .await;
    assert_eq!(
        ev.body["events"].as_array().unwrap().len(),
        5,
        "{:?}",
        ev.body
    );

    // Its manager applies a service account's agent: the account's policy.
    s.grant("user:ada", stafet_proto::Verb::Manage, "svc:ci")
        .await;
    let r = ada
        .put("/agents/helped", &decl("svc:ci", &["user:bob"]))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(takes(&admin, "helped").await.unwrap().2, "svc:ci");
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
        json!({"owner": "user:admin", "card": {"description": "x"},
               "run": {"command": ["a"], "workspace": "worktree"}}),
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
