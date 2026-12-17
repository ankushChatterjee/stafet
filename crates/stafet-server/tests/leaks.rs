//! After a whole flow, no secret value, token or key is anywhere in the
//! database or in anything the server logged, at every level.

mod support;

use std::{
    io::Write,
    sync::{Arc, Mutex, OnceLock},
};

use reqwest::Method;
use serde_json::{Value, json};
use stafet_crypto::webhook::{self, WebhookSecret};
use stafet_proto::Verb;
use stafet_testkit::TestCaller;
use support::TestRunner;

/// Everything every test in this binary logged.
fn captured() -> &'static Arc<Mutex<Vec<u8>>> {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        // Set before the test kit sets its own, so this one wins.
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new("trace"))
            .with_writer(move || Sink(sink.clone()))
            .with_ansi(false)
            .init();
        log
    })
}

struct Sink(Arc<Mutex<Vec<u8>>>);

impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn s(v: &Value) -> String {
    v.as_str().expect("a string").to_owned()
}

#[tokio::test]
async fn no_secret_token_or_key_is_stored_or_logged() {
    captured();
    let (srv, master) = support::with_keyring().await;
    let mut needles: Vec<(&str, String)> = vec![];
    for line in std::fs::read_to_string(&master).unwrap().lines() {
        if !line.starts_with('#') && !line.trim().is_empty() {
            needles.push(("the master key", line.trim().to_owned()));
        }
    }
    let admin = srv.admin().await;
    needles.push(("the admin's token", admin.token.clone()));
    srv.grant("user:ada", Verb::Manage, "channel:web").await;
    let ada = srv.caller("user:ada").await;

    // A secret, twice, with idempotency keys.
    for (i, v) in ["leak-test-value-one-ABCDEFG", "leak-test-value-two-HIJKLMN"]
        .iter()
        .enumerate()
    {
        needles.push(("a secret value", (*v).to_owned()));
        let rb = ada
            .request(Method::PUT, "/secrets/gh")
            .header("idempotency-key", format!("put-{i}"))
            .json(&json!({"value": v, "owner": "user:ada"}));
        assert!(matches!(ada.send(rb).await.status, 200 | 201));
    }
    // A release, through a real claim, with an idempotency key it ignores.
    admin
        .put(
            "/agents/fixer",
            &json!({"owner": "user:ada", "card": {"description": "x"}, "takes_from": ["user:ada"],
            "run": {"command": ["x"], "secrets": [{"name": "gh"}], "runs_on": {"pool": "gpu"}}}),
        )
        .await;
    ada.put(
        "/grants",
        &json!({"principal": "agent:fixer", "verb": "use", "resource": "secret:gh"}),
    )
    .await;
    let runner = TestRunner::new("leaky");
    runner.enrol(&ada, &["gpu"]).await;
    srv.grant(&runner.principal(), Verb::Host, "pool:gpu").await;
    let me = runner.sign_in(&srv).await;
    needles.push(("a runner's token", me.token.clone()));
    needles.push((
        "a runner's key",
        runner.key.to_stored().unwrap().to_string(),
    ));
    let task = s(&ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "x", "for": "agent:fixer"}),
        )
        .await
        .body["id"]);
    let claimed = me
        .post("/tasks/claim", &json!({"agents": ["agent:fixer"]}))
        .await;
    needles.push(("an attempt token", s(&claimed.body["token"])));
    let epoch = claimed.body["task"]["epoch"].as_u64().unwrap().to_string();
    let nonce = runner.nonce(&srv).await;
    let sig = runner.sign(
        "stafet-release-v1",
        &[
            &srv.url,
            &runner.principal(),
            "gh",
            &task,
            &epoch,
            "kept",
            "container",
            &nonce,
        ],
    );
    let rb = me
        .request(Method::POST, "/secrets/gh/release")
        .header("idempotency-key", "release-1")
        .json(
            &json!({"task": task, "agent": "agent:fixer", "mode": "kept", "isolation": "container",
            "nonce": nonce, "signature": sig}),
        );
    let r = me.send(rb).await;
    assert!(
        r.status == 200 && r.body["version"] == json!(2),
        "released: {}",
        r.status
    );

    // A hook of each kind that holds a secret, and deliveries to them.
    for (name, scheme) in [("std", "standard"), ("tok", "token")] {
        let h = ada
            .put(
                &format!("/hooks/{name}"),
                &json!({"channel": "web", "makes": "post", "scheme": scheme}),
            )
            .await;
        let (key, secret) = (s(&h.body["key"]), s(&h.body["secret"]));
        needles.push(("a hook's key", key.clone()));
        needles.push(("a hook's secret", secret.clone()));
        let body = br#"{"type":"x"}"#;
        let mut rb = srv
            .http()
            .post(format!("{}/v1/hooks/{key}/deliver", srv.url))
            .body(body.to_vec());
        if scheme == "standard" {
            let t = support::now(&srv).await;
            let k = WebhookSecret::from_whsec(&secret).unwrap();
            rb = rb
                .header("webhook-id", "m1")
                .header("webhook-timestamp", t.to_string())
                .header(
                    "webhook-signature",
                    webhook::sign_standard(&k, "m1", t, body),
                );
        } else {
            rb = rb.header("x-hook-token", secret.clone());
        }
        assert_eq!(rb.send().await.unwrap().status(), 201);
    }
    // A subscription, and its key read by the sender.
    let sub = ada
        .put(
            "/subscriptions/out",
            &json!({"url": "https://example.com/in", "kinds": [], "under": "web"}),
        )
        .await;
    needles.push(("a subscription's secret", s(&sub.body["secret"])));
    let sender = srv.caller("agent:sender").await;
    needles.push(("the sender's token", sender.token.clone()));
    assert_eq!(sender.get("/subscriptions/out/key").await.status, 200);

    // A person's sign-in by invite, a refresh, and an API key.
    let invite = s(&admin
        .post("/invites", &json!({"principal": "user:bob", "ttl": 600}))
        .await
        .body["token"]);
    needles.push(("an invite", invite.clone()));
    let first = support::token(&srv, &json!({"grant": "invite", "invite": invite})).await;
    let refresh = s(&first.body["refresh_token"]);
    let again = support::token(&srv, &json!({"grant": "refresh", "refresh_token": refresh})).await;
    for t in [&first, &again] {
        needles.push(("an access token", s(&t.body["access_token"])));
        needles.push(("a refresh token", s(&t.body["refresh_token"])));
    }
    let key = ada
        .post(
            "/api-keys",
            &json!({"principal": "user:ada", "ttl": 3600, "name": "laptop"}),
        )
        .await;
    needles.push(("an API key", s(&key.body["token"])));
    let bad: TestCaller = srv.caller_with_token("user:ada".parse().unwrap(), s(&key.body["token"]));
    assert_eq!(bad.get("/auth/whoami").await.status, 200);

    // Every row of every table, as text; bytea shows as hex.
    let tables: Vec<String> = sqlx::query_scalar(
        "select tablename::text from pg_tables where schemaname = 'public' order by 1",
    )
    .fetch_all(srv.ctx().pool())
    .await
    .unwrap();
    assert!(tables.len() > 20, "{tables:?}");
    for (what, needle) in &needles {
        let hex = stafet_crypto::hex(needle.as_bytes());
        for t in &tables {
            let q = format!(
                "select count(*) from \"{t}\" x where strpos(x::text, $1) > 0 or strpos(x::text, $2) > 0"
            );
            let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(q))
                .bind(needle)
                .bind(&hex)
                .fetch_one(srv.ctx().pool())
                .await
                .unwrap();
            assert_eq!(n, 0, "{what} is in table {t}");
        }
    }
    let log = String::from_utf8_lossy(&captured().lock().unwrap()).into_owned();
    assert!(
        log.len() > 10_000,
        "the log was captured: {} bytes",
        log.len()
    );
    assert!(log.contains("secret released"), "the release was logged");
    for (what, needle) in &needles {
        let lines: Vec<String> = log
            .lines()
            .filter(|l| l.contains(needle.as_str()))
            .map(|l| l.replace(needle.as_str(), "<NEEDLE>"))
            .take(5)
            .collect();
        assert!(lines.is_empty(), "{what} is in the log: {lines:#?}");
    }
}
