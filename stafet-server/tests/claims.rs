//! Claims under load, on two copies of the server sharing one database:
//! one holder per task, every task done once, limits kept, and nothing
//! lost when a copy dies mid-load.

mod common;

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use common::*;
use serde_json::json;
use stafet_proto::{Principal, Timestamp};
use stafet_testkit::TestServer;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_racing_claimers_give_one_holder() {
    let s = server(300).await;
    let b = Copy::start(s.db.url(), 300);
    agent(&s, "fixer", &["user:ada"], 50).await;
    let ada = poster(&s, "user:ada", "web").await;
    let fixer = s.caller("agent:fixer").await;
    for round in 0..10 {
        let id = create(&ada, "web", "agent:fixer").await;
        let racers: Vec<_> = (0..50)
            .map(|i| {
                let c = if i % 2 == 0 {
                    fixer.clone()
                } else {
                    fixer.at(&b.url)
                };
                tokio::spawn(async move { c.post("/tasks/claim", &json!({})).await })
            })
            .collect();
        let mut won = 0;
        for r in racers {
            let r = r.await.unwrap();
            assert_eq!(r.status, 200, "{:?}", r.body);
            if !r.body["task"].is_null() {
                assert_eq!(r.body["task"]["id"].as_str(), Some(id.as_str()));
                won += 1;
            }
        }
        assert_eq!(won, 1, "round {round}");
        assert_eq!(task(&ada, &id).await["epoch"], 1);
    }
}

/// The most claims any agent held at once, from the log: each claim runs
/// from its `task.claimed` to the `task.completed` that ends it, by the
/// database's clock. A claim checks the limit after the end it relies on
/// committed, so a later start never overlaps an earlier end it saw.
async fn most_held(s: &TestServer) -> usize {
    let admin = s.admin().await;
    let mut points: HashMap<String, Vec<(Timestamp, i32)>> = HashMap::new();
    let mut agent_of: HashMap<String, String> = HashMap::new();
    for e in all_events(&admin, "task.claimed,task.completed").await {
        let subject = e["subject"].as_str().unwrap().to_owned();
        let at: Timestamp = e["at"].as_str().unwrap().parse().unwrap();
        let agent = if e["kind"] == "task.claimed" {
            let a = e["data"]["assignee"].as_str().unwrap().to_owned();
            agent_of.insert(subject, a.clone());
            points.entry(a).or_default().push((at, 1));
            continue;
        } else {
            agent_of[&subject].clone()
        };
        points.entry(agent).or_default().push((at, -1));
    }
    let mut most = 0;
    for (_, mut p) in points {
        // An end sorts before a start at the same time.
        p.sort();
        let mut held = 0i32;
        for (_, d) in p {
            held += d;
            most = most.max(held as usize);
        }
    }
    most
}

/// Workers claim with waits and complete, switching copies when one stops
/// answering, until `stop`. `done` counts the completions they saw succeed.
async fn work(
    s: &TestServer,
    urls: Vec<String>,
    agents: &[Principal],
    per_agent: usize,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicU32>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = vec![];
    for (ai, a) in agents.iter().enumerate() {
        let me = s.caller(&a.to_string()).await;
        for w in 0..per_agent {
            let (me, urls, s_url) = (me.clone(), urls.clone(), s.url.clone());
            let (stop, done) = (stop.clone(), done.clone());
            let mut at = (ai + w) % urls.len();
            handles.push(tokio::spawn(async move {
                let mut n = (ai * 31 + w * 7) as u64;
                while !stop.load(Ordering::SeqCst) {
                    let c = me.at(&urls[at]);
                    // Mostly one channel at a time, so claims for one agent
                    // race in different channels, as runners with `under` do.
                    n = n.wrapping_mul(6364136223846793005).wrapping_add(1);
                    let k = (n >> 61) as usize;
                    let req = if k == 7 {
                        json!({"wait": 1})
                    } else {
                        json!({"wait": 1, "under": format!("load/c{k}")})
                    };
                    let Some(r) = try_post(&c, "/tasks/claim", &req).await else {
                        at = urls.iter().position(|u| *u == s_url).unwrap();
                        continue;
                    };
                    if r.status == 429 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        continue;
                    }
                    assert_eq!(r.status, 200, "{:?}", r.body);
                    if r.body["task"].is_null() {
                        continue;
                    }
                    let id = r.body["task"]["id"].as_str().unwrap().to_owned();
                    let token = r.body["token"].as_str().unwrap().to_owned();
                    n = n.wrapping_mul(6364136223846793005).wrapping_add(1);
                    tokio::time::sleep(Duration::from_millis(n >> 60)).await;
                    let holder = me.with_token(me.principal.clone(), token);
                    loop {
                        let h = holder.at(&urls[at]);
                        let path = format!("/tasks/{id}/complete");
                        match try_post(&h, &path, &json!({"text": "done"})).await {
                            Some(r) if r.status == 200 => {
                                done.fetch_add(1, Ordering::SeqCst);
                                break;
                            }
                            Some(r) if r.status == 429 => {
                                tokio::time::sleep(Duration::from_millis(20)).await
                            }
                            // The lease ran out; someone else will do it.
                            Some(r) if r.code() == "stale_claim" => break,
                            Some(r) => panic!("{:?}", r.body),
                            None => at = urls.iter().position(|u| *u == s_url).unwrap(),
                        }
                    }
                }
            }));
        }
    }
    handles
}

/// `n` tasks, the next one in the next of seven channels, so an agent's
/// oldest tasks are in different channels and only its own lock orders
/// their claims.
async fn make_tasks(s: &TestServer, n: usize, agents: &[Principal]) {
    let ada = poster(s, "user:ada", "load").await;
    let made: Vec<_> = (0..n)
        .map(|i| {
            let (ada, a) = (ada.clone(), agents[i % agents.len()].to_string());
            tokio::spawn(async move {
                let body = json!({"channel": format!("load/c{}", i % 7), "text": format!("job {i}"), "for": a});
                ada.post("/tasks", &body).await.status
            })
        })
        .collect();
    for m in made {
        assert_eq!(m.await.unwrap(), 201);
    }
}

/// Each task has exactly one `task.completed`, and there are `n` of them.
async fn completed_once(s: &TestServer, n: usize) {
    let admin = s.admin().await;
    let events = all_events(&admin, "task.completed").await;
    let mut per: HashMap<String, u32> = HashMap::new();
    for e in &events {
        *per.entry(e["subject"].as_str().unwrap().to_owned())
            .or_default() += 1;
    }
    assert_eq!(per.len(), n);
    assert!(per.values().all(|&c| c == 1), "a task completed twice");
}

async fn agents(s: &TestServer, n: usize, concurrent: u32) -> Vec<Principal> {
    let mut v = vec![];
    for i in 0..n {
        let name = format!("w{i}");
        agent(s, &name, &["user:ada"], concurrent).await;
        v.push(format!("agent:{name}").parse().unwrap());
    }
    v
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workers_on_two_copies_drain_500_tasks_once_each_within_limits() {
    let s = server(30).await;
    let b = Copy::start(s.db.url(), 30);
    let agents = agents(&s, 5, 3).await;
    make_tasks(&s, 500, &agents).await;
    let done = Arc::new(AtomicU32::new(0));
    let t = Instant::now();
    let urls = vec![s.url.clone(), b.url.clone()];
    let stop = Arc::new(AtomicBool::new(false));
    let handles = work(&s, urls, &agents, 6, stop.clone(), done.clone()).await;
    while done.load(Ordering::SeqCst) < 500 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    stop.store(true, Ordering::SeqCst);
    for h in handles {
        h.await.unwrap();
    }
    let took = t.elapsed();
    let most = most_held(&s).await;
    eprintln!(
        "drained 500 tasks with 30 workers on two copies in {took:?}; most claims held by one agent at once: {most}"
    );
    assert_eq!(done.load(Ordering::SeqCst), 500);
    assert!(
        most <= 3,
        "an agent held {most} claims, over its limit of 3"
    );
    completed_once(&s, 500).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_copy_killed_mid_load_loses_nothing() {
    let s = server(2).await;
    let mut b = Copy::start(s.db.url(), 2);
    let agents = agents(&s, 4, 4).await;
    make_tasks(&s, 300, &agents).await;
    let done = Arc::new(AtomicU32::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let urls = vec![s.url.clone(), b.url.clone()];
    let handles = work(&s, urls, &agents, 5, stop.clone(), done.clone()).await;
    while done.load(Ordering::SeqCst) < 100 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // A runner on the copy's machine dies with it, holding claims.
    let lost = s.caller(&agents[0].to_string()).await.at(&b.url);
    for _ in 0..2 {
        let r = lost.post("/tasks/claim", &json!({})).await;
        assert_eq!(r.status, 200, "{:?}", r.body);
    }
    b.kill();
    eprintln!(
        "killed the second copy after {} completions",
        done.load(Ordering::SeqCst)
    );
    // Everything is finished through the copy left, within a few leases.
    let admin = s.admin().await;
    let end = Instant::now() + Duration::from_secs(30);
    while !admin.get("/tasks?under=load&limit=1").await.body["tasks"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        assert!(Instant::now() < end, "tasks left open after the copy died");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop.store(true, Ordering::SeqCst);
    for h in handles {
        h.await.unwrap();
    }
    completed_once(&s, 300).await;
}

/// Hypothesis: with the per-copy gate, waking 200 waiters for one agent
/// costs each a candidate read or two (autocommit selects) and a few claim
/// transactions in all, not 200 locking transactions holding connections.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_waiters_for_one_task_do_not_stampede_the_database() {
    let s = server(300).await;
    let b = Copy::start(s.db.url(), 300);
    agent(&s, "fixer", &["user:ada"], 1).await;
    let ada = poster(&s, "user:ada", "web").await;
    let fixer = s.caller("agent:fixer").await;
    let pool = s.db.pool(1).await;
    // Transactions in this database so far. Backends report them at most
    // once a second, so every window below is longer than that.
    let xacts = async || -> i64 {
        sqlx::query_scalar(
            "select (xact_commit + xact_rollback)::bigint from pg_stat_database
             where datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for i in 0..200 {
        let c = if i % 2 == 0 {
            fixer.clone()
        } else {
            fixer.at(&b.url)
        };
        let tx = tx.clone();
        tokio::spawn(async move {
            // The servers stop with these still waiting; that is no answer.
            if let Some(r) = try_post(&c, "/tasks/claim", &json!({"wait": 30})).await {
                let _ = tx.send((r, Instant::now()));
            }
        });
    }
    // Each waiter's first look costs about four transactions, 800 in all,
    // and on a busy machine they run for seconds. Counting them as the
    // post's made this test fail: wait until three seconds in a row see
    // no more than the sweeps and pollers make (reports come in bursts,
    // so one quiet second proves little).
    // The waiters themselves give up after 20 seconds (`try_post`).
    let settle = Instant::now() + Duration::from_secs(12);
    let mut last = xacts().await;
    let mut quiet_secs = 0;
    while quiet_secs < 3 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let now = xacts().await;
        quiet_secs = if now - last < 150 { quiet_secs + 1 } else { 0 };
        last = now;
        assert!(Instant::now() < settle, "the waiters never settled");
    }
    let quiet_for = Duration::from_secs(3);
    tokio::time::sleep(quiet_for).await;
    let quiet = xacts().await - last;
    let t = Instant::now();
    let before = xacts().await;
    create(&ada, "web", "agent:fixer").await;
    let (r, at) = rx.recv().await.unwrap();
    assert!(!r.body["task"].is_null(), "{:?}", r.body);
    let won = at - t;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let window = t.elapsed();
    let busy = xacts().await - before;
    // The background at the quiet rate, over the same length of time.
    let background = quiet * window.as_millis() as i64 / quiet_for.as_millis() as i64;
    eprintln!(
        "200 waiters on two copies: won {won:?} after the post; {busy} transactions in \
         {window:?} from the post, against {background} at the quiet rate"
    );
    assert!(won < Duration::from_secs(2));
    assert!(rx.try_recv().is_err(), "nobody else got an answer");
    // About two plain reads per waiter when run alone; the bound leaves
    // room for the tests that run beside it.
    assert!(busy - background < 5 * 200, "{busy} transactions");
}

/// Hypothesis: when 100 tasks are readied at once for one agent and 200
/// waiters wake on two copies, at most one claim per copy waits on the
/// agent's lock at a time, so no copy runs out of connections.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_of_ready_tasks_queues_waiters_in_memory_not_on_locks() {
    let s = server(300).await;
    let b = Copy::start(s.db.url(), 300);
    agent(&s, "fixer", &["user:ada"], 200).await;
    let ada = poster(&s, "user:ada", "web").await;
    let fixer = s.caller("agent:fixer").await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for i in 0..200 {
        let c = if i % 2 == 0 {
            fixer.clone()
        } else {
            fixer.at(&b.url)
        };
        let tx = tx.clone();
        tokio::spawn(async move {
            if let Some(r) = try_post(&c, "/tasks/claim", &json!({"wait": 30})).await {
                let _ = tx.send(r);
            }
        });
    }
    // So claims that all gave up end the test, and do not hang it.
    drop(tx);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let stop = Arc::new(AtomicBool::new(false));
    let pool = s.db.pool(1).await;
    let sampler = {
        let stop = stop.clone();
        tokio::spawn(async move {
            let mut most = 0i64;
            while !stop.load(Ordering::Relaxed) {
                let n: i64 = sqlx::query_scalar(
                    "select count(*) from pg_stat_activity
                     where datname = current_database() and wait_event_type = 'Lock'",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                most = most.max(n);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            most
        })
    };
    let t = Instant::now();
    let tasks: Vec<_> = (0..100)
        .map(|i| json!({"text": format!("job {i}"), "for": "agent:fixer"}))
        .collect();
    let r = ada
        .post("/tasks/batch", &json!({"channel": "web", "tasks": tasks}))
        .await;
    assert_eq!(r.status, 201);
    let mut ids = std::collections::HashSet::new();
    while ids.len() < 100 {
        let r = rx.recv().await.expect("a claim got no answer in time");
        assert_eq!(r.status, 200, "{:?}", r.body);
        assert!(ids.insert(r.body["task"]["id"].as_str().unwrap().to_owned()));
    }
    let took = t.elapsed();
    stop.store(true, Ordering::Relaxed);
    let most = sampler.await.unwrap();
    eprintln!(
        "100 tasks to 200 waiters on two copies: all claimed in {took:?}; most backends waiting on a lock at once: {most}"
    );
    assert!(most <= 2, "{most} claims waited on locks at once");
}
