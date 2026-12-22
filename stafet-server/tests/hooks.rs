//! Hooks in: each scheme's signature, replays, tampering, the size limit,
//! and the listener of their own that takes classical TLS.

mod support;

use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use stafet_crypto::webhook::{self, WebhookSecret};
use stafet_proto::Verb;
use stafet_testkit::{Resp, TestServer};

struct Made {
    key: String,
    secret: String,
}

async fn make(s: &TestServer, name: &str, scheme: &str, makes: &str) -> Made {
    s.grant("user:ada", Verb::Manage, "channel:alerts").await;
    let ada = s.caller("user:ada").await;
    let mut body =
        json!({"channel": "alerts", "makes": makes, "scheme": scheme, "labels": {"src": name}});
    if makes == "task" {
        // Hers, so the hook may say that triage takes what it posts.
        let r = ada
            .put(
                "/agents/triage",
                &json!({"owner": "user:ada", "card": {"description": "triages"}}),
            )
            .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        body["for"] = json!("agent:triage");
    }
    let r = ada.put(&format!("/hooks/{name}"), &body).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert!(r.body["key"].as_str().unwrap().starts_with("stf_h"));
    Made {
        key: r.body["key"].as_str().unwrap().into(),
        secret: r.body["secret"].as_str().unwrap().into(),
    }
}

async fn deliver(s: &TestServer, base: &str, key: &str, headers: HeaderMap, body: &[u8]) -> Resp {
    let c = s.caller("user:nobody").await;
    let rb = s
        .http()
        .post(format!("{base}/v1/hooks/{key}/deliver"))
        .headers(headers)
        .body(body.to_vec());
    c.send(rb).await
}

fn headers(pairs: &[(&'static str, String)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        h.insert(*k, v.parse().unwrap());
    }
    h
}

fn standard(secret: &str, id: &str, ts: i64, body: &[u8]) -> HeaderMap {
    let key = WebhookSecret::from_whsec(secret).unwrap();
    headers(&[
        ("webhook-id", id.into()),
        ("webhook-timestamp", ts.to_string()),
        (
            "webhook-signature",
            webhook::sign_standard(&key, id, ts, body),
        ),
    ])
}

fn github(secret: &str, delivery: &str, body: &[u8]) -> HeaderMap {
    let key = WebhookSecret::from_bytes(secret.as_bytes());
    headers(&[
        ("x-hub-signature-256", webhook::sign_github(&key, body)),
        ("x-github-event", "pull_request".into()),
        ("x-github-delivery", delivery.into()),
    ])
}

fn pagerduty(secret: &str, body: &[u8]) -> HeaderMap {
    let key = WebhookSecret::from_bytes(secret.as_bytes());
    headers(&[("x-pagerduty-signature", webhook::sign_pagerduty(&key, body))])
}

async fn message(s: &TestServer, r: &Resp) -> Value {
    let id = r.body["message"].as_str().expect("a message");
    s.admin().await.get(&format!("/messages/{id}")).await.body
}

/// The refusal an unknown key gets; every bad signature must get it too.
async fn unknown_key_answer(s: &TestServer) -> Value {
    let r = deliver(
        s,
        &s.url,
        &format!("stf_h{}", "A".repeat(43)),
        HeaderMap::new(),
        b"{}",
    )
    .await;
    assert_eq!(r.status, 401);
    r.body
}

#[tokio::test]
async fn standard_deliveries_post_once_and_tampering_is_refused() {
    let (s, _k) = support::with_keyring().await;
    let h = make(&s, "ci", "standard", "post").await;
    let refused = unknown_key_answer(&s).await;
    let now = support::now(&s).await;
    let body = br#"{"type":"build.failed","data":{"title":"main is red"}}"#;
    let r = deliver(
        &s,
        &s.url,
        &h.key,
        standard(&h.secret, "msg_1", now, body),
        body,
    )
    .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(r.body["duplicate"], json!(false));
    let m = message(&s, &r).await;
    assert_eq!(m["author"], json!("hook:ci"));
    assert_eq!(m["text"], json!("build.failed: main is red"));
    assert_eq!(m["data"]["payload"]["data"]["title"], json!("main is red"));
    assert_eq!(m["labels"]["src"], json!("ci"));

    let again = deliver(
        &s,
        &s.url,
        &h.key,
        standard(&h.secret, "msg_1", now, body),
        body,
    )
    .await;
    assert_eq!(
        (again.status, again.body["duplicate"].clone()),
        (200, json!(true))
    );
    assert_eq!(again.body["message"], r.body["message"]);

    let other = WebhookSecret::generate().unwrap().to_whsec();
    let tampered = br#"{"type":"build.failed","data":{"title":"all green"}}"#;
    let cases: Vec<(&str, HeaderMap, &[u8])> = vec![
        (
            "tampered body",
            standard(&h.secret, "msg_2", now, body),
            tampered,
        ),
        ("another secret", standard(&other, "msg_3", now, body), body),
        (
            "another id than signed",
            {
                let mut hm = standard(&h.secret, "msg_4", now, body);
                hm.insert("webhook-id", "msg_5".parse().unwrap());
                hm
            },
            body,
        ),
        ("stale", standard(&h.secret, "msg_6", now - 600, body), body),
        ("unsigned", HeaderMap::new(), body),
    ];
    for (why, hm, b) in cases {
        let r = deliver(&s, &s.url, &h.key, hm, b).await;
        assert_eq!((r.status, &r.body), (401, &refused), "{why}");
    }
    let wrong_key = format!("stf_h{}", h.key[5..].chars().rev().collect::<String>());
    let r = deliver(
        &s,
        &s.url,
        &wrong_key,
        standard(&h.secret, "msg_7", now, body),
        body,
    )
    .await;
    assert_eq!(
        (r.status, &r.body),
        (401, &refused),
        "the secret without the key"
    );
    let r = deliver(
        &s,
        &s.url,
        "../../hooks",
        standard(&h.secret, "msg_8", now, body),
        body,
    )
    .await;
    assert!(matches!(r.status, 401 | 404), "{}", r.status);
    let n: i64 = sqlx::query_scalar("select count(*) from messages where author = 'hook:ci'")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn github_and_pagerduty_replays_are_caught_by_the_body() {
    let (s, _k) = support::with_keyring().await;
    let refused = unknown_key_answer(&s).await;
    let gh = make(&s, "gh", "github", "post").await;
    let body = br#"{"action":"opened","pull_request":{"title":"Fix login"}}"#;
    let r = deliver(&s, &s.url, &gh.key, github(&gh.secret, "d1", body), body).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(
        message(&s, &r).await["text"],
        json!("pull_request.opened: Fix login")
    );
    // GitHub does not sign its delivery ID, so a new one does not make a
    // replay new.
    let again = deliver(&s, &s.url, &gh.key, github(&gh.secret, "d2", body), body).await;
    assert_eq!(
        (again.status, again.body["duplicate"].clone()),
        (200, json!(true))
    );
    let tampered = br#"{"action":"closed","pull_request":{"title":"Fix login"}}"#;
    let r = deliver(
        &s,
        &s.url,
        &gh.key,
        github(&gh.secret, "d3", body),
        tampered,
    )
    .await;
    assert_eq!((r.status, &r.body), (401, &refused));
    let mut bare = github(&gh.secret, "d4", tampered);
    bare.insert("x-hub-signature-256", "sha256=".parse().unwrap());
    assert_eq!(
        deliver(&s, &s.url, &gh.key, bare, tampered).await.status,
        401
    );

    let pd = make(&s, "pd", "pagerduty", "task").await;
    let body = br#"{"event":{"event_type":"incident.triggered","data":{"title":"db down"}}}"#;
    let r = deliver(&s, &s.url, &pd.key, pagerduty(&pd.secret, body), body).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["message"].as_str().unwrap();
    let task = s.admin().await.get(&format!("/tasks/{id}")).await;
    assert_eq!(task.status, 200, "{:?}", task.body);
    assert_eq!(task.body["assignee"], json!("agent:triage"));
    assert_eq!(task.body["owner"], json!("hook:pd"));
    let again = deliver(&s, &s.url, &pd.key, pagerduty(&pd.secret, body), body).await;
    assert_eq!(again.body["duplicate"], json!(true));
    let r = deliver(&s, &s.url, &pd.key, pagerduty(&gh.secret, body), body).await;
    assert_eq!(
        (r.status, &r.body),
        (401, &refused),
        "another hook's secret"
    );
    let rotating = headers(&[(
        "x-pagerduty-signature",
        format!(
            "v1=00ff,{}",
            webhook::sign_pagerduty(&WebhookSecret::from_bytes(pd.secret.as_bytes()), b"{}")
        ),
    )]);
    assert_eq!(
        deliver(&s, &s.url, &pd.key, rotating, b"{}").await.status,
        201,
        "any of several"
    );
}

#[tokio::test]
async fn token_hooks_compare_the_secret_and_dedupe_by_id() {
    let (s, _k) = support::with_keyring().await;
    let refused = unknown_key_answer(&s).await;
    let t = make(&s, "plain", "token", "post").await;
    let body = b"disk full on db-1";
    let with = |tok: &str, id: Option<&str>| {
        let mut h = headers(&[("x-hook-token", tok.to_owned())]);
        if let Some(id) = id {
            h.insert("idempotency-key", id.parse().unwrap());
        }
        h
    };
    let r = deliver(&s, &s.url, &t.key, with(&t.secret, Some("a")), body).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    assert_eq!(
        message(&s, &r).await["data"]["payload"],
        json!("disk full on db-1")
    );
    let r = deliver(&s, &s.url, &t.key, with(&t.secret, Some("b")), body).await;
    assert_eq!(
        r.body["duplicate"],
        json!(false),
        "the sender says it is new"
    );
    let r = deliver(&s, &s.url, &t.key, with(&t.secret, Some("b")), body).await;
    assert_eq!(r.body["duplicate"], json!(true));
    let bearer = headers(&[("authorization", format!("Bearer {}", t.secret))]);
    assert_eq!(
        deliver(&s, &s.url, &t.key, bearer, b"other").await.status,
        201
    );
    let mut near = t.secret.clone();
    near.pop();
    for (why, bad) in [
        ("one character short", near.as_str()),
        ("empty", ""),
        ("wrong", "x"),
    ] {
        let r = deliver(&s, &s.url, &t.key, with(bad, None), body).await;
        assert_eq!((r.status, &r.body), (401, &refused), "{why}");
    }
}

#[tokio::test]
async fn a_delivery_is_at_most_a_megabyte_and_hooks_are_their_channels() {
    let (s, _k) = support::with_keyring().await;
    let t = make(&s, "big", "token", "post").await;
    let big = vec![b'a'; (1 << 20) + 1];
    let r = deliver(
        &s,
        &s.url,
        &t.key,
        headers(&[("x-hook-token", t.secret.clone())]),
        &big,
    )
    .await;
    assert_eq!((r.status, r.code()), (413, "too_large"));
    let bob = s.caller("user:bob").await;
    assert_eq!(bob.get("/hooks/big").await.status, 404);
    assert_eq!(bob.get("/hooks").await.body["hooks"], json!([]));
    let r = bob
        .put(
            "/hooks/mine",
            &json!({"channel": "alerts", "makes": "post", "scheme": "token"}),
        )
        .await;
    assert_eq!(r.status, 404, "bob cannot manage alerts");
    let ada = s.caller("user:ada").await;
    let r = ada
        .put(
            "/hooks/big",
            &json!({"channel": "alerts", "makes": "post", "scheme": "token"}),
        )
        .await;
    assert_eq!(r.status, 200);
    assert!(
        r.body.get("secret").is_none() && r.body.get("key").is_none(),
        "shown once"
    );
    let stored: String = sqlx::query_scalar("select secret from hooks where name = 'big'")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert!(!stored.contains(&t.secret));
    assert_eq!(ada.delete("/hooks/big", &json!({})).await.status, 204);
    let r = deliver(
        &s,
        &s.url,
        &t.key,
        headers(&[("x-hook-token", t.secret.clone())]),
        b"x",
    )
    .await;
    assert_eq!(r.status, 401);
}

#[tokio::test]
async fn hooks_need_a_master_key() {
    let s = TestServer::start().await;
    let r = s
        .admin()
        .await
        .put(
            "/hooks/x",
            &json!({"channel": "alerts", "makes": "post", "scheme": "token"}),
        )
        .await;
    assert_eq!(r.status, 409, "{:?}", r.body);
}

#[tokio::test]
async fn a_hook_acts_with_its_makers_rights_and_its_tasks_begin_with_its_maker() {
    let (s, _k) = support::with_keyring().await;
    let h = make(&s, "ci", "standard", "task").await;
    let admin = s.admin().await;
    let now = support::now(&s).await;
    let body = br#"{"type":"build.failed"}"#;
    let r = deliver(
        &s,
        &s.url,
        &h.key,
        standard(&h.secret, "msg_1", now, body),
        body,
    )
    .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let id = r.body["message"].as_str().unwrap();
    let t = admin.get(&format!("/tasks/{id}")).await.body;
    assert_eq!(t["owner"], "hook:ci");
    assert_eq!(t["origin"], "user:ada", "the account that made the hook");
    let opener = admin.get("/channels?under=alerts").await.body;
    assert_eq!(opener["channels"][0]["opener"], "user:ada");

    // The hook has the rights of the account that made it: lose them, and
    // it posts nowhere.
    let g = json!({"principal": "user:ada", "verb": "manage", "resource": "channel:alerts"});
    assert_eq!(admin.delete("/grants", &g).await.status, 200);
    let r = deliver(
        &s,
        &s.url,
        &h.key,
        standard(&h.secret, "msg_2", now, body),
        body,
    )
    .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("hook ci"),
        "{:?}",
        r.body
    );
    let n = admin.get("/channels/alerts/messages").await.body["messages"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(n, 1, "nothing was posted");
}
