//! The request loop against a scripted board: errors, retries, idempotency
//! keys and long-poll timeouts.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use serde_json::json;
use stafet_client::{
    Client, Error, Retry, StaticToken,
    fake::{FakeBoard, Reply},
    proto::{
        ApiError, ErrorBody, ErrorCode,
        api::{Redacted, credentials::Pass, log::PostMessage, tasks::ClaimRequest},
    },
};

fn fast_retry() -> Retry {
    Retry {
        attempts: 4,
        base: Duration::from_millis(5),
        max_delay: Duration::from_millis(20),
        max_retry_after: Duration::from_secs(5),
    }
}

fn client(b: &FakeBoard) -> Client {
    Client::builder(b.url())
        .credential(StaticToken::new("stf_a_test"))
        .retry(fast_retry())
        .build()
        .unwrap()
}

/// Answers `fail` for the first `n` calls, then `ok`.
fn flaky(n: u32, fail: Reply, ok: Reply) -> impl Fn(&stafet_client::fake::Recorded) -> Reply {
    let count = Arc::new(AtomicU32::new(0));
    move |_| {
        if count.fetch_add(1, Ordering::SeqCst) < n {
            fail.clone()
        } else {
            ok.clone()
        }
    }
}

fn channel() -> stafet_client::proto::ChannelPath {
    "web".parse().unwrap()
}

#[tokio::test]
async fn errors_keep_code_message_hint_and_data() {
    let b = FakeBoard::start().await;
    let e = ApiError::new(ErrorCode::StaleClaim, "the claim ended")
        .with_hint("claim it again")
        .with_data(serde_json::json!({"epoch": 3}));
    let body = ErrorBody::from(e.clone());
    b.on("GET", "/tasks/*", move |_| Reply::json(409, &body));
    let id = stafet_client::proto::Id::new(stafet_client::proto::IdKind::Message);
    let err = client(&b).tasks().get(&id).await.unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::StaleClaim));
    assert_eq!(err.api(), Some(&e));
    assert_eq!(err.status(), Some(409));
    assert_eq!(
        b.requests_to("GET", "/tasks/*").len(),
        1,
        "a 409 is not retried"
    );
}

#[tokio::test]
async fn a_page_that_is_not_the_protocols_still_has_a_code() {
    let b = FakeBoard::start().await;
    b.on("GET", "/agents", |_| {
        Reply::raw(502, "text/html", "<h1>Bad Gateway</h1>")
    });
    let err = Client::builder(b.url())
        .retry(Retry::none())
        .build()
        .unwrap()
        .agents()
        .list()
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::Unknown));
    assert!(err.is_transient());
    assert!(err.to_string().contains("Bad Gateway"), "{err}");
}

#[tokio::test]
async fn reads_retry_on_5xx_and_send_the_token() {
    let b = FakeBoard::start().await;
    let fail = Reply::error(ErrorCode::Internal, "db");
    b.on(
        "GET",
        "/agents",
        flaky(2, fail, Reply::ok(&serde_json::json!({"agents": []}))),
    );
    let got = client(&b).agents().list().await.unwrap();
    assert!(got.agents.is_empty());
    let reqs = b.requests_to("GET", "/agents");
    assert_eq!(reqs.len(), 3);
    assert!(reqs.iter().all(|r| r.bearer() == Some("stf_a_test")));
    assert!(reqs.iter().all(|r| r.header("idempotency-key").is_none()));
}

#[tokio::test]
async fn writes_retry_with_one_idempotency_key() {
    let b = FakeBoard::start().await;
    let fail = Reply::error(ErrorCode::Busy, "busy").header("retry-after", "0");
    let msg = serde_json::json!({
        "id": "msg_0193b2c0f0a07000800000000000000a", "channel": "web", "seq": 1,
        "thread": "msg_0193b2c0f0a07000800000000000000a", "author": "user:ada", "via": null,
        "text": "hi", "data": null, "at": "2026-12-17T08:00:00Z", "trusted": null, "task": null
    });
    b.on(
        "POST",
        "/channels/web/messages",
        flaky(2, fail, Reply::ok(&msg)),
    );
    let post = PostMessage {
        text: "hi".into(),
        ..Default::default()
    };
    client(&b).log().post(&channel(), &post).await.unwrap();
    let reqs = b.requests_to("POST", "/channels/web/messages");
    assert_eq!(reqs.len(), 3);
    let key = reqs[0].header("idempotency-key").unwrap().to_owned();
    assert!(!key.is_empty() && key.len() <= 200);
    assert!(
        reqs.iter()
            .all(|r| r.header("idempotency-key") == Some(&key))
    );

    // A second write is a new request with a new key.
    client(&b).log().post(&channel(), &post).await.unwrap();
    let last = b
        .requests_to("POST", "/channels/web/messages")
        .pop()
        .unwrap();
    assert_ne!(last.header("idempotency-key"), Some(key.as_str()));
}

#[tokio::test]
async fn retry_after_is_waited_for() {
    let b = FakeBoard::start().await;
    let fail = Reply::error(ErrorCode::Busy, "busy").header("retry-after", "1");
    b.on(
        "GET",
        "/agents",
        flaky(1, fail, Reply::ok(&serde_json::json!({"agents": []}))),
    );
    let t = Instant::now();
    client(&b).agents().list().await.unwrap();
    assert!(t.elapsed() >= Duration::from_secs(1), "{:?}", t.elapsed());
}

#[tokio::test]
async fn a_retry_after_too_long_is_not_waited_for() {
    let b = FakeBoard::start().await;
    b.on("GET", "/agents", |_| {
        Reply::error(ErrorCode::Busy, "busy").header("retry-after", "3600")
    });
    let err = client(&b).agents().list().await.unwrap_err();
    match err {
        Error::Api { retry_after, .. } => assert_eq!(retry_after, Some(Duration::from_secs(3600))),
        e => panic!("{e:?}"),
    }
    assert_eq!(b.requests_to("GET", "/agents").len(), 1);
}

#[tokio::test]
async fn a_token_exchange_is_never_repeated_once_sent() {
    let b = FakeBoard::start().await;
    b.on("POST", "/auth/token", |_| {
        Reply::error(ErrorCode::Internal, "boom")
    });
    let req = stafet_client::proto::api::identity::TokenRequest::Refresh {
        refresh_token: stafet_client::proto::api::Redacted::new("stf_r_x"),
    };
    let err = client(&b).auth().token(&req).await.unwrap_err();
    assert_eq!(err.code(), Some(ErrorCode::Internal));
    let reqs = b.requests_to("POST", "/auth/token");
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].bearer().is_none(), "token exchanges are anonymous");
    assert!(reqs[0].header("idempotency-key").is_none());
}

#[tokio::test]
async fn a_dropped_connection_is_retried_for_reads_and_keyed_writes() {
    let b = FakeBoard::start().await;
    let ok = Reply::ok(&serde_json::json!({"agents": []}));
    b.on("GET", "/agents", flaky(1, Reply::hang_up(), ok));
    client(&b).agents().list().await.unwrap();
    assert_eq!(b.requests_to("GET", "/agents").len(), 2);

    b.set_down(true);
    let err = client(&b).agents().list().await.unwrap_err();
    assert!(matches!(err, Error::Transport(_)), "{err:?}");
    assert!(err.is_transient());
    assert!(!err.to_string().contains("stf_a_test"));
}

#[tokio::test]
async fn long_polls_get_longer_timeouts() {
    let b = FakeBoard::start().await;
    let none = serde_json::json!({"task": null});
    b.on("POST", "/tasks/claim", move |_| {
        Reply::ok(&none).after(Duration::from_millis(1500))
    });
    let c = Client::builder(b.url())
        .timeout(Duration::from_secs(1))
        .retry(Retry::none())
        .build()
        .unwrap();
    let waiting = ClaimRequest {
        wait: Some(2),
        ..Default::default()
    };
    let got = c.tasks().claim(&waiting).await.unwrap();
    assert!(got.task.is_none());
    let err = c.tasks().claim(&ClaimRequest::default()).await.unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");
}

#[tokio::test]
async fn clients_share_connections_but_not_credentials() {
    let b = FakeBoard::start().await;
    b.on("GET", "/agents", |_| {
        Reply::ok(&serde_json::json!({"agents": []}))
    });
    let c = client(&b);
    let attempt = c.with_credential(Arc::new(StaticToken::new("stf_t_attempt")));
    attempt.agents().list().await.unwrap();
    c.anonymous().agents().list().await.unwrap();
    let reqs = b.requests_to("GET", "/agents");
    assert_eq!(reqs[0].bearer(), Some("stf_t_attempt"));
    assert_eq!(reqs[1].bearer(), None);
}

#[tokio::test]
async fn debug_never_shows_the_token() {
    let b = FakeBoard::start().await;
    let s = format!("{:?}", client(&b));
    assert!(!s.contains("stf_a_test"), "{s}");
}

/// The store stands in at the same address as the board.
fn with_store(b: &FakeBoard) -> Pass {
    b.on("POST", "/auth/stafet/login", |_| {
        Reply::json(200, &json!({ "auth": { "client_token": "t" } }))
    });
    Pass {
        credential: "GH".into(),
        id: "abc".into(),
        url: b.url().to_string(),
        pass: Redacted::new("p"),
    }
}

/// A secret goes to the store with the pass the board answers, which is
/// waited for; the board gets a mark in its place.
#[tokio::test]
async fn sharing_a_secret_waits_for_a_store_that_is_starting() {
    let b = FakeBoard::start().await;
    let pass = with_store(&b);
    let at = "/channels/web/resources";
    let answer = json!({ "resources": {}, "from": {}, "passes": [pass] });
    b.on("POST", at, move |_| Reply::json(200, &answer));
    let ok = Reply::json(200, &json!({}));
    let stored = "/credentials/data/abc";
    b.on(
        "POST",
        stored,
        flaky(2, Reply::raw(503, "text/plain", ""), ok),
    );
    let secrets = [("GH".to_owned(), Redacted::new("fake-value"))].into();
    let web = "web".parse().unwrap();
    let c = client(&b);
    c.log()
        .share(
            &web,
            &stafet_client::proto::resources::Patch::new(),
            &secrets,
        )
        .await
        .unwrap();
    let sent: serde_json::Value = b.requests_to("POST", at)[0].json();
    assert_eq!(sent, json!({ "GH": { "secret": true } }));
    assert_eq!(b.requests_to("POST", stored).len(), 3);
}

/// The board names a credential just before the store has its value. A
/// reader in between is told to come back, not that there is none.
#[tokio::test]
async fn a_value_not_stored_yet_is_worth_another_try() {
    let b = FakeBoard::start().await;
    let pass = with_store(&b);
    b.on("GET", "/credentials/data/abc", |_| {
        Reply::json(404, &json!({ "errors": [] }))
    });
    let err = client(&b).credentials().read(&pass).await.unwrap_err();
    assert!(err.is_transient(), "{err}");
}
