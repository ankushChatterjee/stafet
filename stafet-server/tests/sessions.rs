//! Sessions: an account's runner process as the server knows it. Opened,
//! listed and ended by the account, its managers and admins; live by the
//! database's clock; the only way to claim for agents one owns.

mod common;
mod support;

use std::time::Duration;

use common::*;
use serde_json::{Value, json};
use stafet_testkit::{TestCaller, TestServer};
use support::TestKey;

async fn session_of(c: &TestCaller, id: &str) -> Value {
    let r = c.get(&format!("/sessions/{id}")).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

/// Waits for `id`'s `ended` to become `want`.
async fn until_ended(c: &TestCaller, id: &str, want: Value) {
    // The sweep runs every 15 seconds, give or take.
    for _ in 0..400 {
        if session_of(c, id).await["ended"] == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!(
        "session {id} never became {want}: {}",
        session_of(c, id).await
    );
}

/// Makes the session look unseen for `secs` more than the server waits.
async fn age(s: &TestServer, id: &str, secs: i64) {
    let uuid = uuid::Uuid::parse_str(id.strip_prefix("ses_").unwrap()).unwrap();
    sqlx::query("update sessions set seen_at = now() - make_interval(secs => $2) where id = $1")
        .bind(uuid)
        .bind(secs as f64)
        .execute(s.ctx().pool())
        .await
        .unwrap();
}

#[tokio::test]
async fn an_account_opens_lists_and_ends_its_own_sessions() {
    let s = server(300).await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let id = open_session(&ada, &["agent:a", "agent:b"]).await;
    assert!(id.starts_with("ses_"), "{id}");
    let got = session_of(&ada, &id).await;
    assert_eq!(got["account"], "user:ada");
    assert_eq!(got["agents"], json!(["agent:a", "agent:b"]));
    assert_eq!(got["live"], json!(true));
    assert_eq!(got["labels"]["host"], "test");

    assert_eq!(bob.get(&format!("/sessions/{id}")).await.status, 404);
    assert_eq!(bob.get("/sessions").await.body["sessions"], json!([]));
    assert_eq!(bob.get("/sessions?account=user:ada").await.status, 403);
    assert_eq!(bob.get("/sessions?all=true").await.status, 403);
    assert_eq!(
        bob.delete(&format!("/sessions/{id}"), &json!({}))
            .await
            .status,
        404
    );
    let admin = s.admin().await;
    let all = admin.get("/sessions?all=true").await;
    assert_eq!(all.body["sessions"].as_array().unwrap().len(), 1);

    // An agent's own token is no account.
    let agent = s.caller("agent:a").await;
    let r = agent
        .post(
            "/sessions",
            &json!({"agents": ["agent:a"], "slots": 1, "labels": {}}),
        )
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    let r = ada
        .post(
            "/sessions",
            &json!({"agents": ["agent:a"], "slots": 0, "labels": {}}),
        )
        .await;
    assert_eq!(r.status, 400, "no slots");

    assert_eq!(
        ada.delete(&format!("/sessions/{id}"), &json!({}))
            .await
            .status,
        204
    );
    let got = session_of(&ada, &id).await;
    assert_eq!(
        (got["live"].clone(), got["ended"].clone()),
        (json!(false), json!("stopped"))
    );
    assert_eq!(ada.get("/sessions").await.body["sessions"], json!([]));
    assert_eq!(
        ada.get("/sessions?ended=true").await.body["sessions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_service_accounts_manager_ends_its_sessions_and_a_stranger_cannot() {
    let s = server(300).await;
    let ci = TestKey::new("svc:ci");
    ci.register(&s, &["user:ada"]).await;
    let me = ci.sign_in(&s).await;
    let id = open_session(&me, &["agent:a"]).await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    assert_eq!(
        ada.get("/sessions?account=svc:ci").await.body["sessions"][0]["id"],
        json!(id)
    );
    assert_eq!(
        bob.delete(&format!("/sessions/{id}"), &json!({}))
            .await
            .status,
        404
    );
    assert_eq!(
        ada.delete(&format!("/sessions/{id}"), &json!({}))
            .await
            .status,
        204
    );
    assert_eq!(
        session_of(&me, &id).await["ended"],
        json!("ended by user:ada")
    );
    // Removing the account ends the rest.
    let other = open_session(&me, &["agent:a"]).await;
    let admin = s.admin().await;
    assert_eq!(
        admin
            .delete("/service-accounts/ci", &json!({}))
            .await
            .status,
        204
    );
    assert_ne!(session_of(&admin, &other).await["ended"], Value::Null);
}

#[tokio::test]
async fn an_ended_session_claims_nothing_and_loses_its_attempt_tokens() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 2).await;
    let ada = poster(&s, "user:ada", "web").await;
    let admin = s.admin().await;
    let id = open_session(&admin, &["agent:fixer"]).await;
    create(&ada, "web", "agent:fixer").await;
    create(&ada, "web", "agent:fixer").await;
    let body = json!({"agents": ["agent:fixer"], "session": id});
    let (t, h) = claim(&s, &admin, body.clone()).await.unwrap();
    assert_eq!(t["holder"]["via"], json!(id));
    assert_eq!(h.get("/auth/whoami").await.body["via"], json!(id));

    assert_eq!(
        admin
            .delete(&format!("/sessions/{id}"), &json!({}))
            .await
            .status,
        204
    );
    assert_eq!(
        h.get("/auth/whoami").await.status,
        401,
        "its tokens went with it"
    );
    let r = admin.post("/tasks/claim", &body).await;
    assert_eq!((r.status, r.code()), (409, "session_ended"), "{:?}", r.body);
    // A session that is not the caller's is as good as none.
    let other = s.caller("user:bob").await;
    let r = other.post("/tasks/claim", &body).await;
    assert_eq!((r.status, r.code()), (409, "session_ended"), "{:?}", r.body);
}

/// The rules of docs/06: a session claims for the agents it names that its
/// account owns; an agent a team owned is nobody's until re-applied.
#[tokio::test]
async fn a_session_claims_for_its_accounts_agents_among_its_own_only() {
    let s = server(300).await;
    let ada = poster(&s, "user:ada", "web").await;
    for (n, owner) in [
        ("mine", "user:ada"),
        ("theirs", "user:bob"),
        ("old", "user:ada"),
    ] {
        agent_with(
            &s,
            n,
            json!({"owner": owner, "card": {"description": "x"}, "takes_from": ["user:ada"]}),
        )
        .await;
        create(&ada, "web", &format!("agent:{n}")).await;
    }
    sqlx::query("update agents set owner = 'team:web', decl = jsonb_set(decl, '{owner}', '\"team:web\"') where name like '%old'")
        .execute(s.ctx().pool())
        .await
        .unwrap();
    s.admin()
        .await
        .put("/teams/web", &json!({"members": ["user:ada"]}))
        .await;
    let id = open_session(&ada, &["agent:mine", "agent:old", "agent:theirs"]).await;
    let ask = |a: &[&str]| json!({"agents": a, "session": id});
    for (who, want) in [("mine", 200), ("theirs", 403), ("old", 403)] {
        let r = ada
            .post("/tasks/claim", &ask(&[&format!("agent:{who}")]))
            .await;
        assert_eq!(r.status, want, "{who}: {:?}", r.body);
    }
    // An agent the session did not name is refused though its account owns it.
    let narrow = open_session(&ada, &["agent:theirs"]).await;
    let r = ada
        .post(
            "/tasks/claim",
            &json!({"agents": ["agent:mine"], "session": narrow}),
        )
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    // The claim names the account, the agent and the session in the log.
    let ev = ada.events("cursor=0&kinds=task.claimed").await;
    let e = &ev.body["events"][0];
    assert_eq!(e["via"], json!(id));
    assert_eq!(e["data"]["account"], "user:ada");
    assert_eq!(e["actor"], "agent:mine");
    assert_eq!(e["data"]["assignee"], "agent:mine");
    assert_eq!(e["data"]["epoch"], 1);
}

#[tokio::test]
async fn an_unseen_session_ends_and_a_sighting_brings_it_back() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let admin = s.admin().await;
    let id = open_session(&admin, &["agent:fixer"]).await;
    let body = json!({"agents": ["agent:fixer"], "session": id});

    // The database's clock decides: age the row, and the sweep ends it.
    age(&s, &id, 600).await;
    assert_eq!(session_of(&admin, &id).await["live"], json!(false));
    until_ended(&admin, &id, json!("not seen")).await;
    // A claim poll is a sighting.
    let r = admin.post("/tasks/claim", &body).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let got = session_of(&admin, &id).await;
    assert_eq!(
        (got["live"].clone(), got["ended"].clone()),
        (json!(true), Value::Null)
    );

    // So is a lease renewal, for a session whose runner was away.
    create(&ada, "web", "agent:fixer").await;
    let (_, h) = claim(&s, &admin, body.clone()).await.unwrap();
    age(&s, &id, 600).await;
    until_ended(&admin, &id, json!("not seen")).await;
    assert_eq!(
        act(&h, &id_of(&h).await, "renew", json!({})).await.status,
        200
    );
    assert_eq!(session_of(&admin, &id).await["ended"], Value::Null);

    // One ended on purpose stays ended.
    admin.delete(&format!("/sessions/{id}"), &json!({})).await;
    age(&s, &id, 600).await;
    let r = admin.post("/tasks/claim", &body).await;
    assert_eq!(r.code(), "session_ended");
}

async fn id_of(h: &TestCaller) -> String {
    h.get("/auth/whoami").await.body["attempt"]["task"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Grants with verb `host`, written before the identity rework, are
/// ignored: they give nothing, and are not listed.
#[tokio::test]
async fn a_stale_host_grant_is_ignored() {
    let s = server(300).await;
    sqlx::query(
        "insert into grants (principal, verb, resource, created_by) values ('user:ada', 'host', 'pool:gpu', 'user:admin')",
    )
    .execute(s.ctx().pool())
    .await
    .unwrap();
    let ada = s.caller("user:ada").await;
    assert_eq!(ada.get("/auth/whoami").await.status, 200);
    let admin = s.admin().await;
    let listed = admin.get("/grants?principal=user:ada").await;
    assert_eq!(listed.status, 200, "{:?}", listed.body);
    assert_eq!(listed.body["grants"], json!([]));
}
