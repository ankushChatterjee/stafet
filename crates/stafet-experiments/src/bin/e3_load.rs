//! E3: load on one machine. Claim latency and throughput at rising rates,
//! the cost of idle claims and streams, event delay, overload, and claims
//! with a large table. See docs/16_testing.md, "Load".
//!
//! `e3_load --part claims|idle|delay|overload|big [--copies N] [--runs N]
//! [--waiters N] [--kind claims|streams]`. `STAFET_BIN` picks the binary;
//! use a release build.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::StreamExt;
use serde_json::{Value, json};
use stafet_experiments::{
    api::Api,
    arg, arg_or,
    board::{Board, Options},
    proc::usage,
    run_dir,
    stats::{mean_ci, percentile, show},
};

const AGENTS: usize = 10;

#[tokio::main]
async fn main() {
    let part = arg("part").unwrap_or_else(|| "claims".into());
    let copies: usize = arg_or("copies", 1);
    let runs: usize = arg_or("runs", 5);
    let out = match part.as_str() {
        "claims" => claims(copies, runs, arg("rate").map(|r| r.parse().unwrap())).await,
        "big" => big(runs).await,
        "idle" => {
            idle(
                arg_or("waiters", 1000),
                &arg("kind").unwrap_or("claims".into()),
            )
            .await
        }
        "delay" => delay(runs).await,
        "overload" => overload(runs).await,
        other => panic!("no part {other}"),
    };
    let file = stafet_experiments::root()
        .join("target/experiments/results")
        .join(format!(
            "e3-{part}-{}.json",
            arg("label").unwrap_or_else(|| format!("c{copies}"))
        ));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, serde_json::to_string_pretty(&out).unwrap()).unwrap();
    println!("written  {}", file.display());
}

struct Setup {
    board: Board,
    /// The API key of each agent.
    agents: Vec<Api>,
    dir: std::path::PathBuf,
}

async fn setup(name: &str, copies: usize, env: &[(&str, String)]) -> Setup {
    let dir = run_dir(name);
    let board = Board::start(
        &dir,
        Options {
            copies,
            env,
            max_connections: 300,
            through_relay: false,
        },
    )
    .await;
    let a = &board.admin;
    ok(a.put("/teams/load", &json!({"members": ["user:exp"]}))
        .await);
    let mut agents = vec![];
    for i in 0..AGENTS {
        let name = format!("agent:load/a{i}");
        ok(a.put(
            &format!("/agents/{name}"),
            &json!({"owner": "team:load", "card": {"description": "load", "skills": []},
                    "takes_from": ["team:load"], "limits": {"concurrent": 1000}}),
        )
        .await);
        agents.push(a.with_token(&board.key(&name).await));
    }
    Setup { board, agents, dir }
}

async fn teardown(mut s: Setup) {
    s.board.stop().await;
    if std::env::var_os("E3_KEEP").is_some() {
        eprintln!("kept  {}", s.dir.display());
        return;
    }
    s.board.pg.destroy();
    let _ = std::fs::remove_dir_all(&s.dir);
}

fn ok(r: Result<stafet_experiments::api::Answer, String>) {
    let a = r.expect("a setup request");
    assert!(a.ok(), "setup: {} {}", a.status, a.body);
}

/// One rate for `secs`: latencies from post answered to claim answered,
/// and lifecycles completed.
struct RateResult {
    lat: Vec<f64>,
    completed: u64,
    posted: u64,
    errors: u64,
}

async fn one_rate(s: &Setup, rate: u32, secs: u64, claimers: usize) -> RateResult {
    let posted_at: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let claimed_at: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
    let completed = Arc::new(AtomicU64::new(0));
    let errors = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let mut tasks = vec![];
    for c in 0..claimers {
        let api = s.agents[c % AGENTS].clone();
        let (claimed_at, completed, errors, stop) = (
            claimed_at.clone(),
            completed.clone(),
            errors.clone(),
            stop.clone(),
        );
        tasks.push(tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                let r = api.post("/tasks/claim", &json!({"wait": 2})).await;
                let Ok(r) = r else {
                    errors.fetch_add(1, Ordering::Relaxed);
                    continue;
                };
                if !r.ok() {
                    errors.fetch_add(1, Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                let Some(id) = r.body["task"]["id"].as_str() else {
                    continue;
                };
                claimed_at
                    .lock()
                    .unwrap()
                    .insert(id.to_owned(), Instant::now());
                let token = r.body["token"].as_str().unwrap_or("");
                let done = api
                    .with_token(token)
                    .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                    .await;
                if done.is_ok_and(|d| d.ok()) {
                    completed.fetch_add(1, Ordering::Relaxed);
                } else {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    let admin = s.board.admin.clone();
    let every = Duration::from_secs_f64(1.0 / f64::from(rate));
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
    let began = Instant::now();
    let mut n = 0u64;
    let mut posts = vec![];
    while began.elapsed() < Duration::from_secs(secs) {
        tick.tick().await;
        let (admin, posted_at, errors) = (admin.clone(), posted_at.clone(), errors.clone());
        let i = n;
        posts.push(tokio::spawn(async move {
            let body = json!({"channel": format!("load/c{}", i % 8), "text": format!("t{i}"),
                              "for": format!("agent:load/a{}", i as usize % AGENTS)});
            match admin.post("/tasks", &body).await {
                Ok(a) if a.ok() => {
                    let at = Instant::now();
                    if let Some(id) = a.body["id"].as_str() {
                        posted_at.lock().unwrap().insert(id.to_owned(), at);
                    }
                }
                _ => {
                    errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
        n += 1;
    }
    for p in posts {
        let _ = p.await;
    }
    // Let the last ones be claimed, then count what finished in the window.
    let done_in_window = completed.load(Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(3)).await;
    stop.store(true, Ordering::Relaxed);
    for t in tasks {
        let _ = t.await;
    }
    let posted_at = posted_at.lock().unwrap();
    let claimed_at = claimed_at.lock().unwrap();
    let lat = posted_at
        .iter()
        .filter_map(|(id, p)| {
            let c = claimed_at.get(id)?;
            Some(c.saturating_duration_since(*p).as_secs_f64())
        })
        .collect();
    RateResult {
        lat,
        completed: done_in_window,
        posted: posted_at.len() as u64,
        errors: errors.load(Ordering::Relaxed),
    }
}

const RATES: [u32; 7] = [10, 25, 50, 100, 200, 400, 800];

/// L1, L2 (and L6 with `seed`): each run a fresh board, rates rising until
/// saturation.
async fn claims(copies: usize, runs: usize, only: Option<u32>) -> Value {
    let mut by_rate: BTreeMap<u32, Vec<Value>> = BTreeMap::new();
    for run in 0..runs {
        let s = setup(&format!("e3-claims-{copies}-{run}"), copies, &[]).await;
        let rates: Vec<u32> = only.map_or(RATES.to_vec(), |r| vec![r]);
        for rate in rates {
            let r = one_rate(&s, rate, 20, 50).await;
            let thr = r.completed as f64 / 20.0;
            let p99 = percentile(&r.lat, 99.0);
            let v = json!({
                "p50": percentile(&r.lat, 50.0), "p95": percentile(&r.lat, 95.0), "p99": p99,
                "per_s": thr, "posted": r.posted, "claimed": r.lat.len(), "errors": r.errors,
            });
            eprintln!("copies {copies} run {run} rate {rate}: {v}");
            by_rate.entry(rate).or_default().push(v);
            if thr < 0.9 * f64::from(rate) || p99 > 2.0 {
                break;
            }
        }
        teardown(s).await;
    }
    summarise(copies, by_rate)
}

fn summarise(copies: usize, by_rate: BTreeMap<u32, Vec<Value>>) -> Value {
    let mut rows = vec![];
    for (rate, vs) in &by_rate {
        let col = |k: &str| vs.iter().filter_map(|v| v[k].as_f64()).collect::<Vec<_>>();
        let (p99m, p99h) = mean_ci(&col("p99"));
        println!(
            "copies {copies}  rate {rate:>4}  runs {}  p50 {}  p95 {}  p99 {}  per_s {}",
            vs.len(),
            show(&col("p50")),
            show(&col("p95")),
            show(&col("p99")),
            show(&col("per_s"))
        );
        rows.push(
            json!({"rate": rate, "runs": vs.len(), "p99_mean": p99m, "p99_ci": p99h,
                         "p50": mean_ci(&col("p50")), "p95": mean_ci(&col("p95")),
                         "per_s": mean_ci(&col("per_s")), "each": vs}),
        );
    }
    json!({"copies": copies, "rates": rows})
}

/// L6: 200,000 finished tasks and 1,000,000 events, made in SQL from the
/// shape of real ones, then L1 at 50/s.
async fn big(runs: usize) -> Value {
    let mut each = vec![];
    for run in 0..runs {
        let mut s = setup(&format!("e3-big-{run}"), 1, &[]).await;
        seed_old(&s).await;
        // Rows made in SQL are a million events the server never saw
        // written: start it again so it begins at the log's end, as it
        // would on a board that grew to this size.
        s.board.restart().await;
        // Statements over 250 ms go to the cluster's log, to say where time went.
        let _ = s.board.pg.psql(
            "postgres",
            "alter system set log_min_duration_statement = 250",
        );
        let _ = s.board.pg.psql("postgres", "select pg_reload_conf()");
        let r = one_rate(&s, 50, 20, 50).await;
        let v = json!({"p50": percentile(&r.lat, 50.0), "p95": percentile(&r.lat, 95.0),
                       "p99": percentile(&r.lat, 99.0), "per_s": r.completed as f64 / 20.0,
                       "errors": r.errors});
        eprintln!("big run {run}: {v}");
        each.push(v);
        teardown(s).await;
    }
    let col = |k: &str| {
        each.iter()
            .filter_map(|v| v[k].as_f64())
            .collect::<Vec<_>>()
    };
    println!(
        "big  p50 {}  p99 {}  per_s {}",
        show(&col("p50")),
        show(&col("p99")),
        show(&col("per_s"))
    );
    json!({"rate": 50, "p99": mean_ci(&col("p99")), "p50": mean_ci(&col("p50")), "each": each})
}

async fn seed_old(s: &Setup) {
    // One real finished task, whose rows are the shape of the old ones.
    let a = &s.board.admin;
    let t = a
        .post(
            "/tasks",
            &json!({"channel": "old", "text": "template", "for": "agent:load/a0"}),
        )
        .await
        .unwrap();
    let id = t.body["id"].as_str().unwrap().to_owned();
    let c = s.agents[0].post("/tasks/claim", &json!({})).await.unwrap();
    let tok = c.body["token"].as_str().unwrap();
    ok(s.agents[0]
        .with_token(tok)
        .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
        .await);
    let sql = format!(
        "begin;
         create temp table old as select n, gen_random_uuid() as u, gen_random_uuid() as r,
           'old/c' || (n % 100) as ch, (n / 100) * 5 as base from generate_series(0, 199999) n;
         insert into messages (id, channel, seq, thread, author, via, text, data, at)
           select u, ch, base + 1, u, 'user:exp', null::text, 'old task ' || n, null::jsonb, now() - interval '30 days' from old
           union all
           select r, ch, base + 5, u, 'agent:load/a0', null::text, 'done', null::jsonb, now() - interval '30 days' from old;
         insert into tasks (id, channel, state, owner, assignee, holder, epoch, lease_until, due_at,
                            created_at, updated_at, search, body)
           select o.u, o.ch, 'completed', t.owner, t.assignee, null, t.epoch, null, null,
                  now() - interval '30 days', now() - interval '30 days', to_tsvector('simple', 'old task'),
                  jsonb_set(jsonb_set(t.body, '{{id}}', to_jsonb('msg_' || replace(o.u::text, '-', ''))),
                            '{{channel}}', to_jsonb(o.ch))
           from old o, tasks t where t.id = '{u}';
         insert into events (xid, id, channel, seq, kind, subject, actor, via, at, data)
           select pg_current_xact_id()::text::bigint + (select xid_offset from kernel_state),
                  gen_random_uuid(), o.ch, o.base + k.k, k.kind,
                  'msg_' || replace((case when k.k = 5 then o.r else o.u end)::text, '-', ''),
                  'user:exp', null, now() - interval '30 days', '{{}}'::jsonb
           from old o, (values (1, 'message.posted'), (2, 'task.created'), (3, 'task.claimed'),
                               (4, 'task.completed'), (5, 'message.posted')) k(k, kind);
         insert into channel_heads (channel, seq, last_at)
           select ch, max(base) + 5, now() - interval '30 days' from old group by ch;
         commit; analyze;",
        u = id.trim_start_matches("msg_").parse::<uuid::Uuid>().unwrap()
    );
    let began = Instant::now();
    s.board
        .pg
        .psql("stafet", &sql)
        .expect("seeding the old rows");
    let n: String = s
        .board
        .pg
        .psql(
            "stafet",
            "select (select count(*) from tasks) || ' ' || (select count(*) from events)",
        )
        .unwrap();
    eprintln!("seeded in {:?}: tasks and events {n}", began.elapsed());
}

/// CPU seconds of the server and of every Postgres process of the cluster.
fn cpu(server: i32, pg_dir: &Path) -> (f64, u64, f64) {
    let (s_cpu, s_rss) = usage(server).unwrap_or((0.0, 0));
    let pids = std::process::Command::new("pgrep")
        .args(["-f", &pg_dir.display().to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut pg = 0.0;
    for p in pids.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
        pg += usage(p).map_or(0.0, |u| u.0);
        // The postmaster's children: backends and workers.
        let kids = std::process::Command::new("pgrep")
            .args(["-P", &p.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        for k in kids.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
            pg += usage(k).map_or(0.0, |u| u.0);
        }
    }
    (s_cpu, s_rss, pg)
}

fn xacts(s: &Setup) -> f64 {
    s.board
        .pg
        .psql(
            "postgres",
            "select sum(xact_commit + xact_rollback) from pg_stat_database",
        )
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

/// L3: `n` waiting claims or open streams on one copy, for 60 s.
async fn idle(n: usize, kind: &str) -> Value {
    let s = setup(&format!("e3-idle-{kind}-{n}"), 1, &[]).await;
    let direct = format!("http://127.0.0.1:{}", s.board.ports[0]);
    let http = reqwest::Client::builder()
        .pool_max_idle_per_host(n + 10)
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicU64::new(0));
    let failures = Arc::new(AtomicU64::new(0));
    let mut tasks = vec![];
    for i in 0..n {
        let tok = s.agents[i % AGENTS].token().to_owned();
        let (http, direct, stop, live, failures) = (
            http.clone(),
            direct.clone(),
            stop.clone(),
            live.clone(),
            failures.clone(),
        );
        let kind = kind.to_owned();
        tasks.push(tokio::spawn(async move {
            // Spread the start over 5 s.
            tokio::time::sleep(Duration::from_millis((i as u64 * 5000) / n as u64)).await;
            while !stop.load(Ordering::Relaxed) {
                if kind == "claims" {
                    live.fetch_add(1, Ordering::Relaxed);
                    let r = http
                        .post(format!("{direct}/v1/tasks/claim"))
                        .bearer_auth(&tok)
                        .json(&json!({"wait": 30}))
                        .send()
                        .await;
                    live.fetch_sub(1, Ordering::Relaxed);
                    if r.map_or(true, |r| !r.status().is_success()) {
                        failures.fetch_add(1, Ordering::Relaxed);
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                } else {
                    let r = http
                        .get(format!("{direct}/v1/events/stream"))
                        .bearer_auth(&tok)
                        .send()
                        .await;
                    match r {
                        Ok(r) if r.status().is_success() => {
                            live.fetch_add(1, Ordering::Relaxed);
                            let mut body = r.bytes_stream();
                            while !stop.load(Ordering::Relaxed) {
                                match tokio::time::timeout(Duration::from_secs(1), body.next())
                                    .await
                                {
                                    Ok(Some(Ok(_))) | Err(_) => {}
                                    _ => break,
                                }
                            }
                            live.fetch_sub(1, Ordering::Relaxed);
                        }
                        _ => {
                            failures.fetch_add(1, Ordering::Relaxed);
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                    }
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(15)).await;
    let pid = s.board.servers[0].pid().unwrap();
    let pg_dir = s.board.dir.join("pg");
    let (c0, _, p0) = cpu(pid, &pg_dir);
    let x0 = xacts(&s);
    let t0 = Instant::now();
    let mut rss_max = 0u64;
    let mut conns_max = 0u64;
    let mut live_min = u64::MAX;
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        rss_max = rss_max.max(usage(pid).map_or(0, |u| u.1));
        let c: u64 = s
            .board
            .pg
            .psql(
                "postgres",
                "select count(*) from pg_stat_activity where datname = 'stafet'",
            )
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        conns_max = conns_max.max(c);
        live_min = live_min.min(live.load(Ordering::Relaxed));
    }
    let secs = t0.elapsed().as_secs_f64();
    let (c1, _, p1) = cpu(pid, &pg_dir);
    let x1 = xacts(&s);
    stop.store(true, Ordering::Relaxed);
    for t in tasks {
        t.abort();
    }
    let out = json!({
        "kind": kind, "waiters": n, "live_min": live_min, "failures": failures.load(Ordering::Relaxed),
        "server_cpu_pct": 100.0 * (c1 - c0) / secs, "server_rss_mb": rss_max as f64 / 1e6,
        "pg_cpu_pct": 100.0 * (p1 - p0) / secs, "pg_xacts_per_s": (x1 - x0) / secs,
        "pg_connections_max": conns_max,
    });
    println!("{out}");
    teardown(s).await;
    out
}

/// L4: post to stream, with 1,000 idle claims open.
async fn delay(runs: usize) -> Value {
    let mut each = vec![];
    for run in 0..runs {
        let s = setup(&format!("e3-delay-{run}"), 1, &[]).await;
        let direct = format!("http://127.0.0.1:{}", s.board.ports[0]);
        let http = reqwest::Client::builder()
            .pool_max_idle_per_host(1100)
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let mut idle = vec![];
        for i in 0..1000 {
            let tok = s.agents[i % AGENTS].token().to_owned();
            let (http, direct, stop) = (http.clone(), direct.clone(), stop.clone());
            idle.push(tokio::spawn(async move {
                while !stop.load(Ordering::Relaxed) {
                    let _ = http
                        .post(format!("{direct}/v1/tasks/claim"))
                        .bearer_auth(&tok)
                        .json(&json!({"wait": 30}))
                        .send()
                        .await;
                }
            }));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        let got: Arc<Mutex<HashMap<String, Instant>>> = Arc::default();
        let g = got.clone();
        let admin = s.board.admin.clone();
        let reader = {
            let r = http
                .get(format!(
                    "{direct}/v1/events/stream?under=delay&kinds=message.posted"
                ))
                .bearer_auth(admin.token())
                .send()
                .await
                .unwrap();
            tokio::spawn(async move {
                let mut body = r.bytes_stream();
                let mut buf = String::new();
                while let Some(Ok(chunk)) = body.next().await {
                    let at = Instant::now();
                    buf.push_str(&String::from_utf8_lossy(&chunk));
                    while let Some(i) = buf.find("\n\n") {
                        let ev: String = buf.drain(..i + 2).collect();
                        for line in ev.lines() {
                            if let Some(d) = line.strip_prefix("data:")
                                && let Ok(v) = serde_json::from_str::<Value>(d.trim())
                                && let Some(sub) = v["subject"].as_str()
                            {
                                g.lock().unwrap().insert(sub.to_owned(), at);
                            }
                        }
                    }
                }
            })
        };
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut sent: Vec<(String, Instant)> = vec![];
        for i in 0..200 {
            let r = admin
                .post(
                    "/channels/delay/messages",
                    &json!({"text": format!("d{i}")}),
                )
                .await
                .unwrap();
            if let Some(id) = r.body["id"].as_str() {
                sent.push((id.to_owned(), Instant::now()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        stop.store(true, Ordering::Relaxed);
        reader.abort();
        for t in idle {
            t.abort();
        }
        let lat: Vec<f64> = {
            let got = got.lock().unwrap();
            sent.iter()
                .filter_map(|(id, at)| {
                    Some(got.get(id)?.saturating_duration_since(*at).as_secs_f64())
                })
                .collect()
        };
        let v = json!({"p50": percentile(&lat, 50.0), "p95": percentile(&lat, 95.0),
                       "p99": percentile(&lat, 99.0), "received": lat.len(), "sent": sent.len()});
        eprintln!("delay run {run}: {v}");
        each.push(v);
        teardown(s).await;
    }
    let col = |k: &str| {
        each.iter()
            .filter_map(|v| v[k].as_f64())
            .collect::<Vec<_>>()
    };
    println!(
        "delay  p50 {}  p95 {}  p99 {}",
        show(&col("p50")),
        show(&col("p95")),
        show(&col("p99"))
    );
    json!({"p99": mean_ci(&col("p99")), "p50": mean_ci(&col("p50")), "each": each})
}

/// L5: a pool of 2 and 400 writers with no pause.
async fn overload(runs: usize) -> Value {
    let mut each = vec![];
    for run in 0..runs {
        let env = [("STAFET_POOL_SIZE", "2".to_string())];
        let s = setup(&format!("e3-overload-{run}"), 1, &env).await;
        let admin = s.board.admin.clone();
        let statuses: Arc<Mutex<BTreeMap<u16, u64>>> = Arc::default();
        let no_retry_after = Arc::new(AtomicU64::new(0));
        let transport = Arc::new(AtomicU64::new(0));
        let acked: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop_at = Instant::now() + Duration::from_secs(20);
        // `--stall S`: from 5 s in, a session holds the messages table for
        // S seconds, so both pooled connections block and requests wait
        // out the pool's 5 s. Added after the first run, which never
        // reached a refusal.
        if let Some(secs) = arg("stall").and_then(|v| v.parse::<u64>().ok()) {
            let pg = s.board.pg.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(5));
                let sql = format!(
                    "begin; lock table messages in access exclusive mode; select pg_sleep({secs}); commit;"
                );
                let _ = pg.psql("stafet", &sql);
            });
        }
        let mut writers = vec![];
        for w in 0..400 {
            let (admin, statuses, nra, transport, acked) = (
                admin.clone(),
                statuses.clone(),
                no_retry_after.clone(),
                transport.clone(),
                acked.clone(),
            );
            writers.push(tokio::spawn(async move {
                let mut i = 0;
                while Instant::now() < stop_at {
                    let key = format!("ov-{run}-{w}-{i}");
                    // The same key until it lands or the time is up.
                    loop {
                        let r = admin
                            .call(
                                reqwest::Method::POST,
                                "/channels/ov/messages",
                                Some(&json!({"text": key})),
                                Some(&key),
                            )
                            .await;
                        match r {
                            Ok(a) => {
                                *statuses.lock().unwrap().entry(a.status).or_default() += 1;
                                if a.ok() {
                                    acked.lock().unwrap().push(key.clone());
                                    break;
                                }
                                let wait = a
                                    .headers
                                    .get("retry-after")
                                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
                                if a.status == 429 && wait.is_none() {
                                    nra.fetch_add(1, Ordering::Relaxed);
                                }
                                tokio::time::sleep(Duration::from_secs(wait.unwrap_or(1))).await;
                            }
                            Err(_) => {
                                transport.fetch_add(1, Ordering::Relaxed);
                                tokio::time::sleep(Duration::from_millis(200)).await;
                            }
                        }
                        if Instant::now() > stop_at {
                            break;
                        }
                    }
                    i += 1;
                }
            }));
        }
        tokio::time::sleep_until((stop_at).into()).await;
        let stopped = Instant::now();
        for w in writers {
            w.abort();
        }
        // Recovery: until one post answers under 200 ms.
        let recovered = loop {
            let t = Instant::now();
            let r = admin
                .post("/channels/ov2/messages", &json!({"text": "probe"}))
                .await;
            if r.is_ok_and(|a| a.ok()) && t.elapsed() < Duration::from_millis(200) {
                break stopped.elapsed().as_secs_f64();
            }
            if stopped.elapsed() > Duration::from_secs(60) {
                break f64::NAN;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        tokio::time::sleep(Duration::from_secs(6)).await;
        let rows = s
            .board
            .pg
            .psql(
                "stafet",
                "select text || ' ' || count(*) from messages where channel = 'ov' group by text",
            )
            .unwrap();
        let mut present: HashMap<String, u64> = HashMap::new();
        for l in rows.lines() {
            if let Some((k, n)) = l.rsplit_once(' ') {
                present.insert(k.to_owned(), n.parse().unwrap_or(0));
            }
        }
        let acked = acked.lock().unwrap().clone();
        let lost = acked.iter().filter(|k| !present.contains_key(*k)).count();
        let doubled = present.values().filter(|n| **n > 1).count();
        let unacked_present = present.len().saturating_sub(acked.len());
        let v = json!({
            "statuses": *statuses.lock().unwrap(), "429_without_retry_after": no_retry_after.load(Ordering::Relaxed),
            "transport_errors": transport.load(Ordering::Relaxed), "acked": acked.len(),
            "lost": lost, "doubled": doubled, "present_not_acked": unacked_present,
            "recovery_s": recovered,
        });
        eprintln!("overload run {run}: {v}");
        each.push(v);
        teardown(s).await;
    }
    json!({"each": each})
}
