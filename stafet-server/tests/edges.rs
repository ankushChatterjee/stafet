//! Named cursors and outbound subscriptions.

mod support;

use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

#[tokio::test]
async fn a_cursor_moves_by_compare_and_set_and_is_its_owners() {
    let s = TestServer::start().await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    assert_eq!(ada.get("/cursors/feed/main").await.status, 404);
    let r = ada
        .put("/cursors/feed/main", &json!({"cursor": "a-1"}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["cursor"], json!("a-1"));
    let r = ada
        .put("/cursors/feed/main", &json!({"cursor": "b-2"}))
        .await;
    assert_eq!((r.status, r.code()), (409, "conflict"), "it exists already");
    assert_eq!(r.body["error"]["data"]["cursor"], json!("a-1"));
    let r = ada
        .put(
            "/cursors/feed/main",
            &json!({"cursor": "b-2", "expect": "a-0"}),
        )
        .await;
    assert_eq!(r.status, 409, "not where expect says");
    let r = ada
        .put(
            "/cursors/feed/main",
            &json!({"cursor": "b-2", "expect": "a-1"}),
        )
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(
        ada.get("/cursors/feed/main").await.body["cursor"],
        json!("b-2")
    );

    assert_eq!(
        bob.get("/cursors/feed/main").await.status,
        404,
        "ada's is not bob's"
    );
    let r = bob.put("/cursors/feed/main", &json!({"cursor": "0"})).await;
    assert_eq!(r.status, 200, "bob has his own");
    assert_eq!(
        ada.get("/cursors/feed/main").await.body["cursor"],
        json!("b-2")
    );
    for bad in ["/cursors/a%20b", "/cursors/a//b"] {
        let r = ada.put(bad, &json!({"cursor": "0"})).await;
        assert!(matches!(r.status, 400 | 404), "{bad}: {}", r.status);
    }
}

#[tokio::test]
async fn subscriptions_need_a_master_key() {
    let s = TestServer::start().await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/subscriptions/out",
            &json!({"url": "https://example.com/in", "kinds": []}),
        )
        .await;
    assert_eq!(r.status, 409, "{:?}", r.body);
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("master key")
    );
}

#[tokio::test]
async fn a_subscriptions_key_is_shown_once_then_only_to_the_sender() {
    let (s, _key) = support::with_keyring().await;
    s.grant("user:ada", Verb::Manage, "channel:web").await;
    s.grant("user:ada", Verb::Manage, "channel:web/*").await;
    let ada = s.caller("user:ada").await;
    let bob = s.caller("user:bob").await;
    let sender = s.caller("agent:sender").await;
    let body =
        json!({"url": "https://hooks.example/in", "kinds": ["message.posted"], "under": "web"});
    let r = ada.put("/subscriptions/web-out", &body).await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let secret = r.body["secret"].as_str().unwrap().to_owned();
    assert!(secret.starts_with("whsec_"));
    assert_eq!(r.body["subscription"]["under"], json!("web"));

    let r = ada.put("/subscriptions/web-out", &body).await;
    assert_eq!(r.status, 200);
    assert!(
        r.body["secret"].is_null(),
        "a change does not show it again"
    );
    assert_eq!(ada.get("/subscriptions/web-out/key").await.status, 404);
    assert_eq!(bob.get("/subscriptions/web-out").await.status, 404);
    assert_eq!(bob.put("/subscriptions/web-out", &body).await.status, 404);
    assert_eq!(
        bob.get("/subscriptions").await.body["subscriptions"],
        json!([])
    );
    let wide = json!({"url": "https://hooks.example/in", "kinds": []});
    assert_eq!(
        ada.put("/subscriptions/all", &wide).await.status,
        404,
        "every channel"
    );

    let r = sender.get("/subscriptions/web-out/key").await;
    assert_eq!(r.status, 200);
    // Compared without printing: a key never goes in a test's output.
    assert!(
        r.body["key"] == json!(secret),
        "the sender reads the key that was shown"
    );
    let reads: i64 = sqlx::query_scalar(
        "select count(*) from subscription_key_reads where principal = 'agent:sender'",
    )
    .fetch_one(s.ctx().pool())
    .await
    .unwrap();
    assert_eq!(reads, 1);
    let stored: String = sqlx::query_scalar("select key from subscriptions")
        .fetch_one(s.ctx().pool())
        .await
        .unwrap();
    assert!(stored.starts_with("aes-256-gcm.v1.") && !stored.contains(&secret[6..]));
    assert_eq!(
        ada.delete("/subscriptions/web-out", &json!({}))
            .await
            .status,
        204
    );
    assert_eq!(sender.get("/subscriptions/web-out/key").await.status, 404);
}
