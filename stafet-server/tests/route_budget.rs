//! The scorer's limits on a real server and Postgres: unset means nothing
//! is scored, an admin sets them for every ranker copy, and each limit
//! (tokens a minute, requests a second, tokens a day) refuses on its own.

mod common;

use common::*;
use serde_json::json;

async fn take(c: &stafet_testkit::TestCaller, lane: &str, tokens: u64) -> serde_json::Value {
    let r = c
        .post("/route/budget", &json!({"lane": lane, "tokens": tokens}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

#[tokio::test]
async fn with_no_limits_set_nothing_is_scored() {
    let s = server(300).await;
    let ranker = s.caller("agent:ranker").await;
    let g = take(&ranker, "tasks", 100).await;
    assert_eq!(
        (g["granted"].as_bool(), g["refused"].as_str()),
        (Some(false), Some("unset"))
    );
    assert_eq!(g["retry_ms"], 0, "waiting does not help");
    let st = ranker.get("/route/budget").await;
    assert_eq!(st.body["from"], "unset");
}

#[tokio::test]
async fn only_admins_set_the_limits_and_every_take_keeps_to_them() {
    let s = server(300).await;
    let ranker = s.caller("agent:ranker").await;
    let limits =
        json!({"tokens_per_minute": 6000, "requests_per_second": 2, "tokens_per_day": 3000});
    let r = ranker.put("/route/budget/settings", &limits).await;
    assert_eq!(
        r.status, 403,
        "the ranker spends the budget; it does not set it"
    );
    let r = s.caller("user:ada").await.get("/route/budget").await;
    assert_eq!(r.status, 403);

    let admin = s.admin().await;
    let r = admin.put("/route/budget/settings", &limits).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["from"], "board");
    assert_eq!(r.body["settings"]["tokens_per_day"], 3000);
    let r = admin
        .put("/route/budget/settings", &json!({"tokens_per_minute": 0}))
        .await;
    assert_eq!(r.status, 400, "0 is no limit's spelling; leaving it out is");

    // Requests a second: two at once, the third refused for a moment.
    assert_eq!(take(&ranker, "tasks", 100).await["granted"], true);
    assert_eq!(take(&ranker, "tasks", 100).await["granted"], true);
    let g = take(&ranker, "tasks", 100).await;
    assert_eq!(g["refused"], "requests");
    assert!(g["retry_ms"].as_u64().unwrap() > 0);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    // Tokens a minute: the tasks lane holds 2,400 of 6,000 and may borrow
    // what the others hold above half their size.
    let g = take(&ranker, "tasks", 2_500).await;
    assert_eq!(g["granted"], true, "{g:?}");
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let g = take(&ranker, "tasks", 3_000).await;
    assert_eq!(g["refused"], "day", "2,700 spent of 3,000 today: {g:?}");

    // A call settled at less than was taken gives the difference back to
    // the day.
    let r = ranker
        .post(
            "/route/budget",
            &json!({"lane": "tasks", "tokens": 500, "taken": 2_500}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let st = ranker.get("/route/budget").await;
    assert_eq!(st.body["tokens_today"], 700.0);
    assert_eq!(st.body["requests_today"], 3);
    let g = take(&ranker, "posts", 2_000).await;
    assert_eq!(g["granted"], true, "{g:?}");
}

#[tokio::test]
async fn tokens_a_minute_refuse_and_say_when_to_try_again() {
    let s = server(300).await;
    let admin = s.admin().await;
    let r = admin
        .put(
            "/route/budget/settings",
            &json!({"tokens_per_minute": 1000}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let ranker = s.caller("agent:ranker").await;
    // Tasks hold 400, and borrow catch-up's 150 above 75 and posts' 450
    // above 225: 700 in all.
    assert_eq!(take(&ranker, "tasks", 700).await["granted"], true);
    let g = take(&ranker, "tasks", 300).await;
    assert_eq!(g["refused"], "tokens", "{g:?}");
    assert!(g["retry_ms"].as_u64().unwrap() >= 50);
    assert_eq!(
        take(&ranker, "posts", 200).await["granted"],
        true,
        "posts keep their own half"
    );
}
