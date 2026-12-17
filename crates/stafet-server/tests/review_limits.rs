//! Review: what one ordinary caller can make every reader load at once.

use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

/// `GET /threads/{id}` reads the whole thread in one answer: no limit, no
/// page. A poster grows a thread without bound, and every reader, the
/// runner's brief included, loads all of it into the server's memory.
#[tokio::test]
async fn a_thread_is_read_a_bounded_page_at_a_time() {
    let s = TestServer::start().await;
    s.grant("user:mallory", Verb::Manage, "channel:web").await;
    let mallory = s.caller("user:mallory").await;
    let root = mallory
        .post("/channels/web/messages", &json!({"text": "root"}))
        .await;
    let id = root.body["id"].as_str().unwrap().to_owned();
    let big = "x".repeat(250 * 1024);
    for _ in 0..80 {
        let r = mallory
            .post(
                "/channels/web/messages",
                &json!({"text": big, "thread": id}),
            )
            .await;
        assert_eq!(r.status, 201);
    }
    let r = mallory.get(&format!("/threads/{id}")).await;
    let n = r.body["messages"].as_array().unwrap().len();
    let bytes = serde_json::to_vec(&r.body).unwrap().len();
    assert!(
        n <= 200 && bytes < 2 << 20,
        "one read answered {n} messages, {bytes} bytes"
    );
    // Following `next` reads the whole thread, each message once.
    let mut seen = vec![];
    let mut next = Some(0u64);
    while let Some(after) = next {
        let r = mallory
            .get(&format!("/threads/{id}?after_seq={after}&limit=7"))
            .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
        let page = r.body["messages"].as_array().unwrap();
        assert!(page.len() <= 7);
        seen.extend(page.iter().map(|m| m["seq"].as_u64().unwrap()));
        next = r.body["next"].as_u64();
    }
    assert_eq!(seen.len(), 81);
    assert!(seen.windows(2).all(|w| w[0] < w[1]));
    let r = mallory.get(&format!("/threads/{id}?limit=0")).await;
    assert_eq!(r.status, 200, "limit 0 is read as 1");
    assert_eq!(r.body["messages"].as_array().unwrap().len(), 1);
}

/// A body over the limit is answered 413, every time. The server answers
/// before it has read the body; if it then closes with the rest unread,
/// the kernel resets the connection and the client loses the answer.
#[tokio::test]
async fn an_oversized_body_always_gets_its_413() {
    let s = TestServer::start().await;
    s.grant("user:big", Verb::Manage, "channel:web").await;
    let big = s.caller("user:big").await;
    let body = serde_json::to_vec(&json!({"text": "x".repeat(8 << 20)})).unwrap();
    let mut lost = vec![];
    for i in 0..20 {
        // A fresh client each time, so each is a new connection.
        let http = reqwest::Client::new();
        let r = http
            .post(format!("{}/v1/channels/web/messages", s.url))
            .bearer_auth(&big.token)
            .header("content-type", "application/json")
            .body(body.clone())
            .send()
            .await;
        match r {
            Ok(r) => assert_eq!(r.status(), 413),
            Err(e) => lost.push(format!("{i}: {e:?}")),
        }
    }
    assert!(
        lost.is_empty(),
        "{} of 20 lost: {:#?}",
        lost.len(),
        &lost[..lost.len().min(2)]
    );
}
