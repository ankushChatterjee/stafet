//! Waiting holds no database connection: 2,000 idle long-polls on a pool
//! of 4, while other requests still get through, and all wake on a post.

use std::time::{Duration, Instant};

use serde_json::json;
use stafet_proto::Verb;
use stafet_testkit::TestServer;

const POLLS: usize = 2000;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_thousand_idle_long_polls_on_a_pool_of_four() {
    let s = TestServer::start_with(|c| {
        c.pool_size = 4;
        // All from one ID, at once.
        c.rate = 0;
        c.pool_wait = Duration::from_secs(10);
    })
    .await;
    s.grant("everyone", Verb::Manage, "channel:q").await;
    let ada = s.caller("user:ada").await;
    let end = ada.get("/events").await.body["cursor"]
        .as_str()
        .unwrap()
        .to_owned();

    let polls: Vec<_> = (0..POLLS)
        .map(|_| {
            let (ada, end) = (ada.clone(), end.clone());
            tokio::spawn(async move {
                ada.get(&format!("/events?cursor={end}&under=q&wait=30"))
                    .await
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let pool = s.ctx().pool();
    eprintln!(
        "with {POLLS} polls waiting: pool size {}, idle {}",
        pool.size(),
        pool.num_idle()
    );
    assert!(
        polls.iter().all(|p| !p.is_finished()),
        "a poll returned early"
    );

    let t = Instant::now();
    let r = ada
        .post("/channels/q/messages", &json!({"text": "wake"}))
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let post = t.elapsed();
    let mut woke = 0;
    for p in polls {
        let r = p.await.unwrap();
        assert_eq!(r.status, 200, "{:?}", r.body);
        woke += usize::from(r.body["events"].as_array().unwrap().len() == 1);
    }
    let all = t.elapsed();
    eprintln!("post took {post:?}; all {POLLS} polls answered {all:?} after it");
    assert_eq!(woke, POLLS);
    assert!(
        all < Duration::from_secs(25),
        "polls woke by timeout, not by the post"
    );
}
