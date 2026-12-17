//! Every clock fires, on a real server with short settings: start, lease,
//! attempt and deadline. (`needs` is in tasks.rs, with the diamond.)

mod common;

use std::time::Duration;

use common::*;
use serde_json::{Value, json};
use stafet_testkit::TestCaller;

/// The `task.expired` events about `id`: their clock and reason.
async fn expired(c: &TestCaller, id: &str) -> Vec<(String, String)> {
    let r = c.events("cursor=0&kinds=task.expired").await;
    r.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["subject"] == id)
        .map(|e| {
            let s = |v: &Value| v.as_str().unwrap_or("").to_owned();
            (s(&e["data"]["clock"]), s(&e["data"]["reason"]))
        })
        .collect()
}

async fn start_deadline(c: &TestCaller, channel: &str, person: Option<&str>) {
    let r = c
        .put(
            &format!("/channels/{channel}/settings"),
            &json!({"start_deadline": 1, "person": person}),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
}

#[tokio::test]
async fn the_start_clock_waits_for_a_busy_agent_and_moves_on_from_an_absent_one() {
    let s = server(300).await;
    agent(&s, "busy", &["user:ada"], 1).await;
    agent(&s, "lazy", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "w").await;
    start_deadline(&ada, "w/busy", None).await;
    start_deadline(&ada, "w/absent", Some("user:ada")).await;
    start_deadline(&ada, "w/nobody", None).await;

    let first = create(&ada, "w/busy", "agent:busy").await;
    let busy = s.caller("agent:busy").await;
    claim(&s, &busy, json!({"id": first})).await.unwrap();
    let waiting = create(&ada, "w/busy", "agent:busy").await;
    let absent = create(&ada, "w/absent", "agent:lazy").await;
    let no_person = create(&ada, "w/nobody", "agent:inbox").await;

    // An absent agent: to the inbox; the inbox absent too: to the person.
    let t = until(&ada, &absent, 5, |t| t["assignee"] == "agent:inbox").await;
    assert_eq!(t["tried"], json!(["agent:lazy"]));
    let t = until(&ada, &absent, 5, |t| t["assignee"] == "user:ada").await;
    assert_eq!(
        (t["state"].as_str(), t["tried"].clone()),
        (Some("ready"), json!(["agent:lazy", "agent:inbox"]))
    );
    assert_eq!(t["due"], json!(null), "a person has no start clock");
    // An absent inbox and no person: a question for whoever looks.
    let t = until(&ada, &no_person, 5, |t| t["state"] == "blocked").await;
    assert_eq!(t["hold"]["kind"], "question");
    assert_eq!(
        expired(&ada, &no_person).await,
        [("start".into(), "not started in time".into())]
    );
    // The busy agent kept its task through all of that.
    let t = task(&ada, &waiting).await;
    assert_eq!(
        (t["assignee"].as_str(), t["tried"].clone()),
        (Some("agent:busy"), json!([]))
    );
    assert!(expired(&ada, &waiting).await.is_empty());
}

#[tokio::test]
async fn a_lease_not_renewed_runs_out_and_attempts_run_out_into_a_hold() {
    let s = server(1).await;
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web", "text": "x", "for": "agent:fixer", "max_attempts": 2}),
        )
        .await;
    let id = r.body["id"].as_str().unwrap().to_owned();
    let fixer = s.caller("agent:fixer").await;
    let (_, first) = claim(&s, &fixer, json!({})).await.unwrap();
    let t = until(&ada, &id, 5, |t| t["state"] == "ready").await;
    assert_eq!(
        (t["attempts"].as_u64(), t["holder"].clone()),
        (Some(1), json!(null))
    );
    assert_eq!(
        act(&first, &id, "renew", json!({})).await.code(),
        "stale_claim"
    );
    claim(&s, &fixer, json!({})).await.unwrap();
    let t = until(&ada, &id, 5, |t| t["state"] == "blocked").await;
    assert_eq!(t["hold"]["kind"], "attempts");
    assert_eq!(
        expired(&ada, &id).await,
        [
            ("lease".into(), String::new()),
            ("lease".into(), String::new())
        ]
    );
}

#[tokio::test]
async fn a_renewed_lease_holds_until_the_attempt_limit() {
    let s = server(1).await;
    agent_with(
        &s,
        "slow",
        json!({
            "owner": "team:web", "card": {"description": "slow"}, "takes_from": ["user:ada"],
            "limits": {"concurrent": 1, "attempt": 2},
        }),
    )
    .await;
    let ada = poster(&s, "user:ada", "web").await;
    let id = create(&ada, "web", "agent:slow").await;
    let slow = s.caller("agent:slow").await;
    let (_, h) = claim(&s, &slow, json!({})).await.unwrap();
    // Renewing every half second keeps a one-second lease past its end...
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(act(&h, &id, "renew", json!({})).await.status, 200);
    }
    // ...but not past the agent's two-second attempt limit.
    let t = until(&ada, &id, 5, |t| t["state"] == "ready").await;
    assert_eq!(t["attempts"], 1);
    assert_eq!(
        expired(&ada, &id).await,
        [("attempt".into(), "timeout".into())]
    );
}

#[tokio::test]
async fn a_deadline_blocks_an_open_task_and_ends_its_claim() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 2).await;
    let ada = poster(&s, "user:ada", "web").await;
    let soon = (time::OffsetDateTime::now_utc() + time::Duration::seconds(1))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let mut ids = vec![];
    for _ in 0..2 {
        let r = ada
            .post(
                "/tasks",
                &json!({"channel": "web", "text": "x", "for": "agent:fixer", "deadline": soon}),
            )
            .await;
        assert_eq!(r.status, 201, "{:?}", r.body);
        ids.push(r.body["id"].as_str().unwrap().to_owned());
    }
    let fixer = s.caller("agent:fixer").await;
    let (_, h) = claim(&s, &fixer, json!({"id": ids[0]})).await.unwrap();
    for id in &ids {
        let t = until(&ada, id, 5, |t| t["state"] == "blocked").await;
        assert_eq!(t["hold"]["kind"], "deadline");
        assert_eq!(
            expired(&ada, id).await,
            [("deadline".into(), String::new())]
        );
    }
    assert_eq!(
        act(&h, &ids[0], "renew", json!({})).await.code(),
        "stale_claim"
    );
    // Unblocking drops the passed deadline, or it would block it again.
    let r = act(&ada, &ids[1], "unblock", json!({})).await;
    assert_eq!(
        (r.body["state"].as_str(), r.body["deadline"].clone()),
        (Some("ready"), json!(null))
    );
}
