//! Two needs of one task completed at the same moment, in two channels.
//! A trigger holds each commit back: a's for 1 s, b's for 2 s, and b starts
//! while a is open. So b queues the dependent while a's row is there, and
//! the needs sweep runs between a's commit and b's: the window in which a
//! dependent used to be taken off the queue, found unready, and dropped.

mod common;

use std::time::{Duration, Instant};

use common::*;
use serde_json::json;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_need_completed_while_the_sweep_runs_still_readies_its_dependent() {
    let s = server(300).await;
    agent(&s, "fixer", &["user:ada"], 2).await;
    let ada = poster(&s, "user:ada", "web").await;
    let fixer = s.caller("agent:fixer").await;
    let a = create(&ada, "web/a", "agent:fixer").await;
    let b = create(&ada, "web/b", "agent:fixer").await;
    let r = ada
        .post(
            "/tasks",
            &json!({"channel": "web/c", "text": "after both", "for": "agent:fixer", "needs": [a, b]}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    let c = r.body["id"].as_str().unwrap().to_owned();
    let (_, ha) = claim(&s, &fixer, json!({"id": a}))
        .await
        .expect("a claimed");
    let (_, hb) = claim(&s, &fixer, json!({"id": b}))
        .await
        .expect("b claimed");

    // At commit, a's completion waits 1 s and b's 2 s.
    let pool = s.db.pool(1).await;
    sqlx::raw_sql(
        "create table slow_subject (subject text primary key, secs float8 not null);
         create function slow_commit() returns trigger language plpgsql as $$
         begin
           if new.kind = 'task.completed' then
             perform pg_sleep(coalesce(
               (select secs from slow_subject where subject = new.subject), 0));
           end if;
           return null;
         end $$;
         create constraint trigger slow_commit after insert on events
           deferrable initially deferred for each row execute function slow_commit();",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("insert into slow_subject values ($1, 1), ($2, 2)")
        .bind(&a)
        .bind(&b)
        .execute(&pool)
        .await
        .unwrap();

    let first = {
        let a = a.clone();
        tokio::spawn(async move {
            ha.post(&format!("/tasks/{a}/complete"), &json!({"text": "a"}))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = hb
        .post(&format!("/tasks/{b}/complete"), &json!({"text": "b"}))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let r = first.await.unwrap();
    assert_eq!(r.status, 200, "{:?}", r.body);

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let t = ada.get(&format!("/tasks/{c}")).await;
        if t.body["state"] == "ready" {
            break;
        }
        assert!(Instant::now() < deadline, "c is {}", t.body["state"]);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
