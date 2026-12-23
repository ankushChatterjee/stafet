//! Credentials: the board stores no value and releases none. A session
//! states the names its runner holds for each agent; a claim goes to it only
//! for agents whose names it covers; the runner reports each
//! use, and the right people read the audit (docs/07_secrets.md).

mod common;

use common::*;
use serde_json::{Value, json};
use stafet_proto::Verb;
use stafet_testkit::{TestCaller, TestServer};

async fn worker(s: &TestServer, name: &str, secrets: Value) {
    agent_with(
        s,
        name,
        json!({"owner": "user:ada", "card": {"description": name},
               "takes_from": ["user:ada"],
               "run": {"command": ["work"], "secrets": secrets}}),
    )
    .await;
    // An agent reads with its owner's rights.
    s.grant("user:ada", Verb::Read, "channel:web").await;
}

/// A session of `who` for `agent` that states `names` for it.
async fn session_with(who: &TestCaller, agent: &str, names: &[&str]) -> String {
    let r = who
        .post(
            "/sessions",
            &json!({"agents": [agent], "slots": 4, "labels": {},
                    "credentials": {agent: names}}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

/// What a claim through `sid` answers.
async fn take(who: &TestCaller, sid: &str, agent: &str) -> Value {
    let r = who
        .post("/tasks/claim", &json!({"session": sid, "agents": [agent]}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

async fn setup() -> (TestServer, TestCaller) {
    let s = server(300).await;
    let ada = poster(&s, "user:ada", "web").await;
    (s, ada)
}

#[tokio::test]
async fn the_secrets_routes_and_the_use_verb_are_gone() {
    let (s, ada) = setup().await;
    for (m, path) in [
        ("GET", "/secrets"),
        ("GET", "/secrets/gh"),
        ("PUT", "/secrets/gh"),
        ("POST", "/secrets/gh/release"),
        ("POST", "/secrets/gh/uses"),
        ("GET", "/secrets/gh/audit"),
    ] {
        let r = match m {
            "GET" => ada.get(path).await,
            "PUT" => {
                ada.put(path, &json!({"value": "v", "owner": "user:ada"}))
                    .await
            }
            _ => ada.post(path, &json!({})).await,
        };
        assert_eq!(r.status, 404, "{m} {path}: {:?}", r.body);
    }
    // A `use` grant is refused, and so is a grant on a secret.
    for body in [
        json!({"principal": "agent:fixer", "verb": "use", "resource": "channel:web"}),
        json!({"principal": "user:ada", "verb": "read", "resource": "secret:gh"}),
        json!({"principal": "user:ada", "verb": "read", "resource": "channel:web",
               "conditions": {"hosts": ["a.com"]}}),
    ] {
        let r = s.admin().await.put("/grants", &body).await;
        assert!(
            r.status == 400 || r.status == 422,
            "{body}: {} {:?}",
            r.status,
            r.body
        );
    }
}

/// Rows from before are left in the table and ignored: they neither break
/// sign-in or listing nor grant anything.
#[tokio::test]
async fn an_old_use_grant_is_ignored() {
    let (s, ada) = setup().await;
    for (p, v, r) in [
        ("user:ada", "use", "secret:gh"),
        ("user:ada", "manage", "secret:gh"),
        ("agent:fixer", "use", "secret:gh"),
    ] {
        sqlx::query(
            "insert into grants (principal, verb, resource, conditions, created_by)
             values ($1, $2, $3, '{\"hosts\": [\"a.com\"]}', 'user:admin')",
        )
        .bind(p)
        .bind(v)
        .bind(r)
        .execute(s.ctx().pool())
        .await
        .unwrap();
    }
    assert_eq!(ada.get("/auth/whoami").await.status, 200);
    let fresh = s.caller("user:ada").await;
    assert_eq!(fresh.get("/auth/whoami").await.status, 200);
    let listed = s.admin().await.get("/grants").await;
    assert_eq!(listed.status, 200, "{:?}", listed.body);
    assert!(
        !listed.body.to_string().contains("secret:"),
        "{:?}",
        listed.body
    );
    let can = ada
        .post("/can", &json!({"verb": "manage", "resource": "svc:gh"}))
        .await;
    assert_eq!(can.body["allowed"], json!(false));
}

#[tokio::test]
async fn a_session_states_names_only_for_its_own_agents() {
    let (_s, ada) = setup().await;
    let sid = session_with(&ada, "agent:w", &["GH", "NPM"]).await;
    let got = ada.get(&format!("/sessions/{sid}")).await.body;
    assert_eq!(got["credentials"], json!({"agent:w": ["GH", "NPM"]}));
    for bad in [
        json!({"agents": ["agent:w"], "slots": 1, "credentials": {"agent:other": ["GH"]}}),
        json!({"agents": ["agent:w"], "slots": 1, "credentials": {"agent:w": ["a b"]}}),
    ] {
        let r = ada.post("/sessions", &bad).await;
        assert_eq!(r.status, 400, "{bad}: {:?}", r.body);
    }
}

/// A version that needs less makes a waiting task claimable: the claim
/// that waits looks again at once.
#[tokio::test]
async fn an_agent_declared_anew_wakes_a_waiting_claim() {
    let (s, ada) = setup().await;
    worker(&s, "w", json!(["GH", "NPM"])).await;
    create(&ada, "web", "agent:w").await;
    let sid = session_with(&ada, "agent:w", &["GH"]).await;
    let waiting = tokio::spawn({
        let ada = ada.clone();
        let b = json!({"session": sid, "wait": 20});
        async move { ada.post("/tasks/claim", &b).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    worker(&s, "w", json!(["GH"])).await;
    let got = tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
        .await
        .expect("the waiting claim takes it")
        .unwrap();
    assert_eq!(got.body["agent"]["name"], "agent:w", "{:?}", got.body);
}

/// What is stated for a pattern holds for each agent it matches, and adds
/// to what is stated for the agent itself.
#[tokio::test]
async fn names_may_be_stated_by_pattern() {
    let (s, ada) = setup().await;
    worker(&s, "web/w", json!(["GH", "NPM"])).await;
    create(&ada, "web", "agent:web/w").await;
    let open = async |held: Value| {
        let b = json!({"agents": ["agent:*"], "slots": 1, "credentials": held});
        let r = ada.post("/sessions", &b).await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        r.body["id"].as_str().unwrap().to_owned()
    };
    let elsewhere = open(json!({"agent:ops/*": ["GH", "NPM"], "agent:web/w": ["GH"]})).await;
    let both = open(json!({"agent:web/*": ["NPM"], "agent:web/w": ["GH"]})).await;
    assert!(take(&ada, &elsewhere, "agent:web/w").await["task"].is_null());
    let got = take(&ada, &both, "agent:web/w").await;
    assert_eq!(got["task"]["state"], "claimed", "{got:?}");
}

/// A session claims for an agent only if it states every name in the
/// declaration of the version being claimed.
#[tokio::test]
async fn a_claim_needs_every_name_the_agent_declares() {
    let (s, ada) = setup().await;
    worker(&s, "w", json!(["GH", "NPM"])).await;
    create(&ada, "web", "agent:w").await;
    let none = session_with(&ada, "agent:w", &[]).await;
    let part = session_with(&ada, "agent:w", &["GH"]).await;
    let all = session_with(&ada, "agent:w", &["GH", "NPM", "EXTRA"]).await;
    assert!(take(&ada, &none, "agent:w").await["task"].is_null());
    assert!(take(&ada, &part, "agent:w").await["task"].is_null());
    // The task stayed ready for the session that can fill it.
    let got = take(&ada, &all, "agent:w").await;
    assert_eq!(got["task"]["state"], "claimed", "{got:?}");

    // A new version that needs more takes the session out again.
    worker(&s, "w", json!(["GH", "NPM", "MORE"])).await;
    create(&ada, "web", "agent:w").await;
    assert!(take(&ada, &all, "agent:w").await["task"].is_null());
}

fn use_of(task: &str, credential: &str, path: &str, allowed: bool) -> Value {
    json!({"credential": credential, "agent": "agent:w", "task": task, "epoch": 1,
           "host": "api.example.com", "method": "GET", "path": path, "allowed": allowed,
           "reason": if allowed { Value::Null } else { json!("host not allowed") }})
}

#[tokio::test]
async fn a_runner_reports_uses_and_its_managers_and_admins_read_them() {
    let (s, ada) = setup().await;
    worker(&s, "w", json!([])).await;
    let sid = session_with(&ada, "agent:w", &["GH"]).await;
    let task = create(&ada, "web", "agent:w").await;

    let rb = ada
        .request(reqwest::Method::POST, "/credentials/uses")
        .header("idempotency-key", "r1")
        .json(&json!({"session": sid, "uses": [
            use_of(&task, "GH", "/a", true), use_of(&task, "GH", "/b", false),
            use_of(&task, "NPM", "/c", true)]}));
    let r = ada.send(rb).await;
    assert_eq!((r.status, r.body["recorded"].clone()), (200, json!(3)));
    // Sent again with the same key it is not recorded twice.
    let rb = ada
        .request(reqwest::Method::POST, "/credentials/uses")
        .header("idempotency-key", "r1")
        .json(&json!({"session": sid, "uses": [
            use_of(&task, "GH", "/a", true), use_of(&task, "GH", "/b", false),
            use_of(&task, "NPM", "/c", true)]}));
    assert_eq!(ada.send(rb).await.status, 200);

    // Newest first, stamped with the account and session by the board, and
    // with its own time.
    let got = ada.get("/credentials/uses").await;
    assert_eq!(got.status, 200, "{:?}", got.body);
    let uses = got.body["uses"].as_array().unwrap();
    assert_eq!(uses.len(), 3, "{uses:?}");
    assert_eq!(uses[0]["path"], "/c");
    assert_eq!(uses[0]["account"], "user:ada");
    assert_eq!(uses[0]["session"], json!(sid));
    assert_eq!(uses[1]["allowed"], json!(false));
    assert_eq!(uses[1]["reason"], "host not allowed");
    let at = time::OffsetDateTime::parse(
        uses[0]["at"].as_str().unwrap(),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    assert!((time::OffsetDateTime::now_utc() - at).whole_seconds().abs() < 60);
    // Filters.
    let gh = ada.get("/credentials/uses?credential=GH").await;
    assert_eq!(gh.body["uses"].as_array().unwrap().len(), 2);
    let one = ada.get("/credentials/uses?limit=1").await;
    assert_eq!(one.body["uses"].as_array().unwrap().len(), 1);
    let by_task = ada.get(&format!("/credentials/uses?task={task}")).await;
    assert_eq!(by_task.body["uses"].as_array().unwrap().len(), 3);

    // Someone else's session takes no report, and sees nothing of ada's.
    let bob = s.caller("user:bob").await;
    let r = bob
        .post(
            "/credentials/uses",
            &json!({"session": sid, "uses": [use_of(&task, "GH", "/x", true)]}),
        )
        .await;
    assert_eq!(r.status, 404, "{:?}", r.body);
    assert_eq!(bob.get("/credentials/uses").await.body["uses"], json!([]));
    assert_eq!(
        bob.get("/credentials/uses?account=user:ada").await.status,
        403
    );
    // An admin reads anyone's; so does a service account's manager its own.
    let admin = s.admin().await;
    assert_eq!(
        admin.get("/credentials/uses?account=user:ada").await.body["uses"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        admin.get("/credentials/uses").await.body["uses"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // A bound on one report.
    let many: Vec<Value> = (0..501)
        .map(|i| use_of(&task, "GH", &format!("/{i}"), true))
        .collect();
    let r = ada
        .post("/credentials/uses", &json!({"session": sid, "uses": many}))
        .await;
    assert_eq!(r.status, 400);
}

#[tokio::test]
async fn a_service_accounts_managers_read_its_audit() {
    let s = server(300).await;
    let admin = s.admin().await;
    let r = admin
        .put("/service-accounts/ci", &json!({"managers": ["user:ada"]}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    assert_eq!(
        ada.get("/credentials/uses?account=svc:ci").await.status,
        200
    );
    assert_eq!(
        bob.get("/credentials/uses?account=svc:ci").await.status,
        403
    );
}
