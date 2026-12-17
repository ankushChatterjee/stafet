//! A database that goes away and comes back: callers are told to try again,
//! and a retried write happens once. A relay in front of Postgres does the
//! cutting, so the server's own connections are the ones that break.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use reqwest::Method;
use serde_json::json;
use stafet_testkit::TestServer;
use tokio::net::{TcpListener, TcpStream};

/// A TCP relay to `to`. While `cut` is set it drops every connection.
fn relay(to: String, cut: Arc<AtomicBool>) -> u16 {
    let std = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    std.set_nonblocking(true).expect("nonblocking");
    let port = std.local_addr().expect("addr").port();
    let listener = TcpListener::from_std(std).expect("listener");
    tokio::spawn(async move {
        while let Ok((mut a, _)) = listener.accept().await {
            let (to, cut) = (to.clone(), cut.clone());
            tokio::spawn(async move {
                if cut.load(Ordering::SeqCst) {
                    return;
                }
                let mut b = TcpStream::connect(to).await.expect("postgres");
                let until_cut = async {
                    while !cut.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut a, &mut b) => {}
                    () = until_cut => {}
                }
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn a_database_cut_answers_503_and_a_retried_write_happens_once() {
    let cut = Arc::new(AtomicBool::new(false));
    let flag = cut.clone();
    let s = TestServer::start_with(move |c| {
        let mut url = reqwest::Url::parse(&c.database_url).expect("url");
        let host = url.host_str().expect("host").to_owned();
        let port = relay(format!("{host}:{}", url.port().unwrap_or(5432)), flag);
        url.set_host(Some("127.0.0.1")).expect("host");
        url.set_port(Some(port)).expect("port");
        c.database_url = url.into();
    })
    .await;
    let admin = s.admin().await;
    let body = json!({ "text": "once" });
    let post = || {
        admin
            .request(Method::POST, "/channels/ops/messages")
            .header("idempotency-key", "the-one")
            .json(&body)
    };
    cut.store(true, Ordering::SeqCst);
    // Longer than the relay takes to notice.
    tokio::time::sleep(Duration::from_millis(50)).await;
    for _ in 0..5 {
        let r = post().send().await.expect("the server still answers");
        assert_eq!(r.status(), 503);
        assert!(r.headers().contains_key("retry-after"));
        let b: serde_json::Value = r.json().await.expect("json");
        assert_eq!(b["error"]["code"], "unavailable");
    }
    let ready = reqwest::get(format!("{}/readyz", s.url))
        .await
        .expect("readyz");
    assert_eq!(ready.status(), 503);

    cut.store(false, Ordering::SeqCst);
    for _ in 0..2 {
        let r = admin.send(post()).await;
        assert!(r.status < 300, "{:?}", r.body);
    }
    let n: i64 = sqlx::query_scalar("select count(*) from messages where text = 'once'")
        .fetch_one(&s.db.pool(1).await)
        .await
        .expect("count");
    assert_eq!(n, 1);
}
