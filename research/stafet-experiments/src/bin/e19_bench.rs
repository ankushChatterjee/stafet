//! E19: what the identity and access rework costs, and the whole path. See
//! `e19/README.md`, where the hypotheses are.
//!
//! `e19_bench --part ops|policies|depth|renew|forbid|rights|can|path
//! --run N [--copies N] [--held N] [--rates R,R] [--before] [--label L]`.
//! One run a call, on a board of its own, so runs of two builds can
//! alternate. `STAFET_BIN` picks the binary; use a release build.

use std::{
    collections::{BTreeMap, HashMap},
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, Row};
use stafet_crypto::webhook::{WebhookSecret, sign_standard, verify_standard};
use stafet_experiments::{
    api::Api,
    arg, arg_or,
    board::ADMIN,
    load::{AGENTS, Setup, load_average, ok, one_rate, setup, teardown, xacts},
    now_secs,
    proc::{Proc, Spec, cpu, stafet},
    stats::percentile,
};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() {
    let part = arg("part").expect("--part");
    let run: usize = arg_or("run", 0);
    let before = load_average();
    let began = Instant::now();
    let mut out = match part.as_str() {
        "ops" => ops(run).await,
        "policies" => policies(run).await,
        "depth" => depth(run).await,
        "renew" => renew(run).await,
        "forbid" => forbid(run).await,
        "rights" => rights(run).await,
        "can" => can(run).await,
        "path" => path(run).await,
        other => panic!("no part {other}"),
    };
    out["run"] = json!(run);
    out["at"] = json!(now_secs());
    out["load_average"] = json!([before, load_average()]);
    out["seconds"] = json!(began.elapsed().as_secs());
    let label = arg("label").unwrap_or_else(|| "new".into());
    let file = stafet_experiments::root()
        .join("target/experiments/results")
        .join(format!("e19-{part}-{label}-{run}.json"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, serde_json::to_string_pretty(&out).unwrap()).unwrap();
    println!("{part} {label} {run}: {out}");
}

fn dist(v: &[f64]) -> Value {
    json!({"n": v.len(), "p50": percentile(v, 50.0), "p95": percentile(v, 95.0),
           "p99": percentile(v, 99.0), "max": percentile(v, 100.0)})
}

fn numbers(name: &str, default: &[u32]) -> Vec<u32> {
    arg(name).map_or(default.to_vec(), |r| {
        r.split(',').map(|r| r.parse().expect("a number")).collect()
    })
}

fn load_channels() -> Vec<String> {
    (0..8).map(|c| format!("load/c{c}")).collect()
}

/// One client, one request at a time: each step of `n` lifecycles in each
/// of `channels`, taking turns, so whatever drifts, drifts for all.
async fn steps(s: &Setup, channels: &[&str], n: usize) -> Vec<Value> {
    let mut all = vec![BTreeMap::new(); channels.len()];
    for i in 0..n {
        for (c, by) in channels.iter().zip(&mut all) {
            lifecycle(s, c, i, by).await;
        }
    }
    all.iter()
        .map(|by| {
            by.iter()
                .map(|(k, v): (&&str, &Vec<f64>)| ((*k).to_owned(), dist(v)))
                .collect::<serde_json::Map<_, _>>()
                .into()
        })
        .collect()
}

async fn lifecycle(s: &Setup, channel: &str, i: usize, by: &mut BTreeMap<&str, Vec<f64>>) {
    let admin = &s.board.admin;
    let a = &s.agents[0];
    {
        let t = Instant::now();
        let made = ok(admin
            .post(
                "/tasks",
                &json!({"channel": channel, "text": format!("s{i}"), "for": "agent:load/a0"}),
            )
            .await);
        by.entry("create")
            .or_default()
            .push(t.elapsed().as_secs_f64());
        let id = made["id"].as_str().unwrap();
        let t = Instant::now();
        let c = ok(a.post("/tasks/claim", &json!({})).await);
        by.entry("claim")
            .or_default()
            .push(t.elapsed().as_secs_f64());
        assert_eq!(c["task"]["id"], id, "it claimed the task just made");
        let h = a.with_token(c["token"].as_str().unwrap());
        let t = Instant::now();
        ok(h.post(&format!("/tasks/{id}/renew"), &json!({})).await);
        by.entry("renew")
            .or_default()
            .push(t.elapsed().as_secs_f64());
        let t = Instant::now();
        ok(
            h.post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                .await,
        );
        by.entry("complete")
            .or_default()
            .push(t.elapsed().as_secs_f64());
        let t = Instant::now();
        ok(admin
            .post(
                &format!("/channels/{channel}/messages"),
                &json!({"text": format!("m{i}")}),
            )
            .await);
        by.entry("post")
            .or_default()
            .push(t.elapsed().as_secs_f64());
    }
}

async fn ops(run: usize) -> Value {
    let s = setup(&format!("e19-ops-{run}"), 1, &[]).await;
    steps(&s, &["load/c0"], 100).await; // warm
    let out = json!({"steps": steps(&s, &["load/c0"], 500).await[0]});
    teardown(s).await;
    out
}

// ---- policies in scope --------------------------------------------------

const OTHERS: usize = 40;

/// Agents of the same account that take no part, for policies to name.
async fn others(s: &Setup) {
    for i in 0..OTHERS {
        ok(s.board
            .admin
            .put(
                &format!("/agents/agent:other/o{i}"),
                &json!({"owner": ADMIN, "card": {"description": "other", "skills": []}}),
            )
            .await);
    }
}

/// Policy `i` of the mix: of four, two permits for other agents (the server
/// does not read those for a claim by `load/*`), one permit for the team the
/// claimers' owner is in and one forbid for anyone (it reads both, and
/// neither matches).
fn mixed(i: usize, path: &str) -> String {
    let resource = format!("resource in Channel::\"{path}\"");
    let when = format!("when {{ resource.author == Actor::\"user:nobody{i}\" }}");
    match i % 4 {
        0 | 1 => format!(
            "permit (principal == Agent::\"other/o{}\", action == Action::\"take\", {resource}) {when};",
            i % OTHERS
        ),
        2 => format!(
            "permit (principal in Team::\"load\", action == Action::\"take\", {resource}) {when};"
        ),
        _ => format!("forbid (principal, action == Action::\"take\", {resource}) {when};"),
    }
}

/// A forbid for anyone that is read and evaluated, and does not match.
fn forbids(i: usize, path: &str) -> String {
    mixed(4 * i + 3, path)
}

async fn put_policies(s: &Setup, sources: Vec<String>) -> Vec<String> {
    let mut ids = vec![];
    for source in sources {
        let v = ok(s
            .board
            .admin
            .post("/policies", &json!({"source": source}))
            .await);
        ids.push(v["id"].as_str().unwrap().to_owned());
    }
    ids
}

async fn retire(s: &Setup, ids: Vec<String>) {
    for id in ids {
        ok(s.board
            .admin
            .delete(&format!("/policies/{id}"), &json!({}))
            .await);
    }
}

/// How many stored policies the server weighs for `load/a0` on a task in
/// `channel`, by its own answer about one nobody may take.
async fn weighed(s: &Setup, channel: &str) -> usize {
    let v = ok(s
        .board
        .admin
        .post("/can", &question(channel, "user:stranger"))
        .await);
    assert_eq!(v["decision"], false, "{v}");
    v["context"]["applied"]
        .as_array()
        .map_or(0, |a| a.iter().filter(|p| p["id"] != "builtin:own").count())
}

fn question(channel: &str, author: &str) -> Value {
    json!({"subject": {"type": "agent", "id": "load/a0"}, "action": {"name": "take"},
           "resource": {"type": "task", "id": "new",
                        "properties": {"channel": channel, "author": author, "origin": author}}})
}

struct Arm {
    name: String,
    policies: Vec<String>,
    /// How many of them the server must weigh for a claim.
    read: usize,
    channels: Vec<String>,
}

/// Finishes what a rate past saturation left, so the next arm does not.
async fn drain(s: &Setup) {
    let ready = || {
        let n = s
            .board
            .pg
            .psql("stafet", "select count(*) from tasks where state = 'ready'");
        n.unwrap().parse::<u64>().unwrap()
    };
    while ready() > 0 {
        futures::future::join_all(s.agents.iter().map(|a| async move {
            for _ in 0..50 {
                let c = ok(a.post("/tasks/claim", &json!({})).await);
                let Some(id) = c["task"]["id"].as_str() else {
                    return;
                };
                ok(a.with_token(c["token"].as_str().unwrap())
                    .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                    .await);
            }
        }))
        .await;
    }
}

/// Each arm on one board, in an order that rotates with the run.
async fn arms(s: &Setup, mut arms: Vec<Arm>, run: usize, default_rates: &[u32]) -> Value {
    let k = run % arms.len();
    arms.rotate_left(k);
    // The first arm must not pay for a cold server.
    one_rate(s, &load_channels(), 100, 5, 50).await;
    let mut out = serde_json::Map::new();
    for a in arms {
        // Each channel is opened first, so an ancestor's settings exist.
        for c in &a.channels {
            ok(s.board
                .admin
                .post(&format!("/channels/{c}/messages"), &json!({"text": "open"}))
                .await);
        }
        let ids = put_policies(s, a.policies).await;
        let n = weighed(s, &a.channels[0]).await;
        assert_eq!(n, a.read, "{}: policies weighed for a claim", a.name);
        assert_eq!(weighed(s, "none/c0").await, 0, "the reference has none");
        // A step's time drifts as the board fills, by more than a policy
        // costs, so the reference takes turns with the arm.
        let both = steps(s, &["none/c0", &a.channels[0]], 300).await;
        let mut rates = serde_json::Map::new();
        for rate in numbers("rates", default_rates) {
            let load = load_average();
            let r = one_rate(s, &a.channels, rate, 10, 50).await;
            assert!(!r.lat.is_empty(), "it claimed something");
            drain(s).await;
            let mut v = r.json(10);
            v["load_average"] = json!(load);
            rates.insert(rate.to_string(), v);
        }
        let v = json!({"written": ids.len(), "weighed": n, "rates": rates, "steps": both[1], "reference": both[0]});
        eprintln!("run {run} {}: {v}", a.name);
        out.insert(a.name, v);
        retire(s, ids).await;
    }
    out.into()
}

async fn policies(run: usize) -> Value {
    let s = setup(&format!("e19-policies-{run}"), 1, &[]).await;
    others(&s).await;
    let mix = |n: usize| Arm {
        name: format!("mix-{n}"),
        policies: (0..n).map(|i| mixed(i, "load")).collect(),
        read: (0..n).filter(|i| i % 4 >= 2).count(),
        channels: load_channels(),
    };
    let all = |n: usize| Arm {
        name: format!("read-{n}"),
        policies: (0..n).map(|i| forbids(i, "load")).collect(),
        read: n,
        channels: load_channels(),
    };
    let list = vec![mix(0), mix(10), mix(100), mix(1000), all(100), all(1000)];
    let v = arms(&s, list, run, &[100, 400]).await;
    teardown(s).await;
    json!({"arms": v})
}

/// Tasks 1, 4 and 8 segments down, with no policies and with 100 on the
/// path, spread over its levels.
async fn depth(run: usize) -> Value {
    let s = setup(&format!("e19-depth-{run}"), 1, &[]).await;
    others(&s).await;
    let arm = |d: usize, n: usize| {
        let levels: Vec<String> = (1..=d)
            .map(|k| {
                (0..k)
                    .map(|j| format!("d{d}n{n}s{j}"))
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .collect();
        Arm {
            name: format!("depth-{d}-policies-{n}"),
            // Half are for another agent, half are weighed, at each level.
            policies: (0..n)
                .map(|i| {
                    let path = &levels[(i / 2) % d];
                    if i % 2 == 0 {
                        mixed(4 * i, path)
                    } else {
                        forbids(i, path)
                    }
                })
                .collect(),
            read: n / 2,
            channels: vec![levels[d - 1].clone()],
        }
    };
    let list = [1, 4, 8]
        .iter()
        .flat_map(|d| [arm(*d, 0), arm(*d, 100)])
        .collect();
    let v = arms(&s, list, run, &[100]).await;
    teardown(s).await;
    json!({"arms": v})
}

// ---- renewals -----------------------------------------------------------

/// Makes and claims `n` tasks, spread over the agents.
async fn hold(s: &Setup, n: usize, channel: &str) -> Vec<(usize, String, Api)> {
    let mut held = vec![];
    for i in 0..n {
        ok(s.board
            .admin
            .post(
                "/tasks",
                &json!({"channel": format!("{channel}{}", i % 8), "text": format!("h{i}"),
                        "for": format!("agent:load/a{}", i % AGENTS)}),
            )
            .await);
        let a = &s.agents[i % AGENTS];
        let c = ok(a.post("/tasks/claim", &json!({})).await);
        let id = c["task"]["id"].as_str().expect("a claim").to_owned();
        held.push((i % AGENTS, id, a.with_token(c["token"].as_str().unwrap())));
    }
    held
}

/// `--held` claims renewing every third of a 30 s lease, for 40 s.
async fn renew(run: usize) -> Value {
    let held_n: usize = arg_or("held", 100);
    let lease = 30u64;
    let every = Duration::from_secs(lease / 3);
    let env = [("STAFET_LEASE_SECS", lease.to_string())];
    let s = setup(&format!("e19-renew-{held_n}-{run}"), 1, &env).await;
    // Claims renew from the moment they are made: making 1,000 takes a
    // good part of a lease.
    let lat: Arc<Mutex<Vec<(Instant, f64)>>> = Arc::default();
    let refused = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let mut tasks = vec![];
    let filling = Instant::now();
    for chunk in 0..held_n.div_ceil(100) {
        let n = (held_n - chunk * 100).min(100);
        for (i, (_, id, api)) in hold(&s, n, "load/c").await.into_iter().enumerate() {
            let (lat, refused, stop) = (lat.clone(), refused.clone(), stop.clone());
            let first = every.mul_f64(((chunk * 100 + i) as f64 * 0.618) % 1.0);
            tasks.push(tokio::spawn(async move {
                tokio::time::sleep(first).await;
                let mut tick = tokio::time::interval(every);
                while !stop.load(Ordering::Relaxed) {
                    tick.tick().await;
                    let t = Instant::now();
                    match api.post(&format!("/tasks/{id}/renew"), &json!({})).await {
                        Ok(a) if a.ok() => {
                            lat.lock().unwrap().push((t, t.elapsed().as_secs_f64()));
                        }
                        _ => {
                            refused.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }));
        }
    }
    let filled = filling.elapsed().as_secs_f64();
    tokio::time::sleep(every + Duration::from_secs(1)).await;
    let pid = s.board.servers[0].pid().unwrap();
    let pg = s.board.dir.join("pg");
    let (c0, _, p0) = cpu(pid, &pg);
    let x0 = xacts(&s);
    let t0 = Instant::now();
    tokio::time::sleep(Duration::from_secs(40)).await;
    let (c1, rss, p1) = cpu(pid, &pg);
    let x1 = xacts(&s);
    let secs = t0.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    for t in tasks {
        t.abort();
    }
    let lat: Vec<f64> = lat
        .lock()
        .unwrap()
        .iter()
        .filter(|(t, _)| *t >= t0)
        .map(|(_, d)| *d)
        .collect();
    let live = s
        .board
        .pg
        .psql(
            "stafet",
            "select count(*) from tasks where state = 'claimed'",
        )
        .unwrap();
    let out = json!({
        "held": held_n, "live_after": live, "fill_s": filled, "renewals": lat.len(),
        "renewals_per_s": lat.len() as f64 / secs, "refused": refused.load(Ordering::Relaxed),
        "latency": dist(&lat), "server_cpu_pct": 100.0 * (c1 - c0) / secs,
        "server_rss_mb": rss as f64 / 1e6, "pg_cpu_pct": 100.0 * (p1 - p0) / secs,
        "pg_xacts_per_s": (x1 - x0) / secs,
    });
    teardown(s).await;
    out
}

// ---- a forbid while agents work -----------------------------------------

/// 200 held claims, 20 an agent, renewing every 10 s; open tasks offered by
/// the real ranker and claimed by all ten agents. Ten seconds in, the board
/// forbids `load/a0` to take anything under `load`.
async fn forbid(run: usize) -> Value {
    let lease = 30u64;
    let every = Duration::from_secs(lease / 3);
    let env = [("STAFET_LEASE_SECS", lease.to_string())];
    let s = setup(&format!("e19-forbid-{run}"), 1, &env).await;
    let admin = s.board.admin.clone();
    for i in 0..AGENTS {
        ok(admin
            .put(
                &format!("/agents/agent:load/a{i}"),
                &json!({"owner": ADMIN, "card": {"description": "load", "skills": []},
                        "limits": {"concurrent": 1000},
                        "wants": [{"channel": "load", "labels": {"route": "any"}}]}),
            )
            .await);
    }
    let held = hold(&s, 200, "load/held").await;
    let ended: Arc<Mutex<Vec<(usize, Instant, Value)>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let mut tasks = vec![];
    for (i, (agent, id, api)) in held.into_iter().enumerate() {
        let (ended, stop) = (ended.clone(), stop.clone());
        // Twenty claims an agent, evenly over the interval.
        let first = every.mul_f64((i / AGENTS) as f64 / 20.0);
        tasks.push(tokio::spawn(async move {
            tokio::time::sleep(first).await;
            let mut tick = tokio::time::interval(every);
            while !stop.load(Ordering::Relaxed) {
                tick.tick().await;
                match api.post(&format!("/tasks/{id}/renew"), &json!({})).await {
                    Ok(a) if a.ok() => {}
                    Ok(a) => {
                        ended.lock().unwrap().push((agent, Instant::now(), a.body));
                        return;
                    }
                    Err(e) => eprintln!("a renewal: {e}"),
                }
            }
        }));
    }
    let mut helper = helper(&s, false).await;
    // Agents that take what they are offered.
    for i in 0..2 * AGENTS {
        let (api, stop) = (s.agents[i % AGENTS].clone(), stop.clone());
        tasks.push(tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                let Ok(r) = api
                    .post("/tasks/claim", &json!({"wait": 2, "under": "load/open"}))
                    .await
                else {
                    continue;
                };
                if let Some(id) = r.body["task"]["id"].as_str() {
                    let _ = api
                        .with_token(r.body["token"].as_str().unwrap())
                        .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                        .await;
                }
            }
        }));
    }
    let poster = {
        let (admin, stop) = (admin.clone(), stop.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(50));
            let mut i = 0;
            while !stop.load(Ordering::Relaxed) {
                tick.tick().await;
                let _ = admin
                    .post(
                        "/tasks",
                        &json!({"channel": format!("load/open/c{}", i % 8), "text": format!("o{i}"),
                                "labels": {"route": "any"}}),
                    )
                    .await;
                i += 1;
            }
        })
    };
    let mut conn = PgConnection::connect(&s.board.db_url()).await.unwrap();
    // Until the ranker offers and `a0` has claimed an open task.
    let waited = Instant::now();
    loop {
        let n: i64 = sqlx::query_scalar(
            "select count(*) from events where kind = 'task.claimed'
             and channel like 'load/open/%' and actor = 'agent:load/a0'",
        )
        .fetch_one(&mut conn)
        .await
        .unwrap();
        if n >= 5 {
            break;
        }
        assert!(waited.elapsed() < Duration::from_secs(90), "no offers");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    let early = ended.lock().unwrap().len();
    let sent = Instant::now();
    ok(admin
        .post(
            "/policies",
            &json!({"source": "forbid (principal == Agent::\"load/a0\", action == Action::\"take\", resource in Channel::\"load\");"}),
        )
        .await);
    let answered = Instant::now();
    let at: String = sqlx::query_scalar("select clock_timestamp()::text")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    let named = admin
        .post(
            "/tasks",
            &json!({"channel": "load/held0", "text": "after", "for": "agent:load/a0"}),
        )
        .await
        .unwrap();
    tokio::time::sleep(every + Duration::from_secs(10)).await;
    stop.store(true, Ordering::Relaxed);
    let _ = poster.await;
    for t in tasks {
        t.abort();
    }
    helper.interrupt(Duration::from_secs(5)).await;
    let count = |sql: &str| {
        s.board
            .pg
            .psql(
                "stafet",
                &sql.replace("$AT", &format!("'{at}'::timestamptz")),
            )
            .unwrap()
            .parse::<f64>()
            .unwrap_or(f64::NAN)
    };
    let offers =
        "from route_offers o join route_revisions r on r.task = o.task and r.revision = o.revision";
    let ended = ended.lock().unwrap().clone();
    let gone: Vec<f64> = ended
        .iter()
        .filter(|(a, ..)| *a == 0)
        .map(|(_, t, _)| t.saturating_duration_since(answered).as_secs_f64())
        .collect();
    let out = json!({
        "write_ms": 1000.0 * (answered - sent).as_secs_f64(),
        "affected": 20, "ended": gone.len(), "ended_before_the_forbid": early,
        "ended_as_refused": ended.iter().filter(|(a, _, b)| *a == 0 && b["error"]["data"]["ended"] == "refused"
            || *a == 0 && b["data"]["ended"] == "refused").count(),
        "ended_after_s": dist(&gone),
        "others_ended": ended.iter().filter(|(a, ..)| *a != 0).count(),
        "still_held_by_it": count("select count(*) from tasks where state = 'claimed' and holder = 'agent:load/a0'"),
        "offers_to_it_before": count(&format!("select count(*) {offers} where o.agent = 'agent:load/a0' and r.written_at <= $AT")),
        "offers_to_it_after": count(&format!("select count(*) {offers} where o.agent = 'agent:load/a0' and r.written_at > $AT")),
        "offers_to_others_after": count(&format!("select count(*) {offers} where o.agent <> 'agent:load/a0' and r.written_at > $AT")),
        "claims_by_it_before": count("select count(*) from events where kind = 'task.claimed' and actor = 'agent:load/a0' and channel like 'load/open/%' and at <= $AT"),
        "claims_by_it_after": count("select count(*) from events where kind = 'task.claimed' and actor = 'agent:load/a0' and at > $AT"),
        "claims_by_others_after": count("select count(*) from events where kind = 'task.claimed' and actor <> 'agent:load/a0' and at > $AT"),
        "a_task_named_for_it_after": named.status,
        "example": ended.iter().find(|(a, ..)| *a == 0).map(|(_, _, b)| b.clone()),
    });
    teardown(s).await;
    out
}

/// `stafet helper` with the ranker by rules, and the sender if `sends`.
async fn helper(s: &Setup, sends: bool) -> Proc {
    let a = &s.board.admin;
    for p in ["agent:ranker", "agent:sender"] {
        for (v, r) in [
            ("read", "channel:load"),
            ("read", "channel:helper"),
            ("post", "channel:helper"),
        ] {
            ok(a.put(
                "/grants",
                &json!({"principal": p, "verb": v, "resource": r}),
            )
            .await);
        }
        let file = s.dir.join(format!("{}.token", &p[6..]));
        std::fs::write(file, s.board.key(p).await).unwrap();
    }
    let d = s.dir.display();
    let mut yaml = format!(
        "url: {}\nstate_dir: {d}/helper-state\nnotices: helper\nranker:\n  credential: {{ file: {d}/ranker.token }}\n  scorer: rules\n",
        s.board.url
    );
    if sends {
        yaml.push_str(&format!(
            "sender:\n  credential: {{ file: {d}/sender.token }}\n  allow_private: true\n  timeout: 5\n  refresh: 2\n"
        ));
    }
    let file = s.dir.join("helper.yaml");
    std::fs::write(&file, yaml).unwrap();
    let mut p = Proc::new(Spec {
        name: "helper".into(),
        program: stafet_experiments::stafet_bin(),
        args: ["helper", "start", "--config", &file.display().to_string()]
            .map(str::to_owned)
            .to_vec(),
        env: vec![
            ("STAFET_HOME".into(), s.board.home.display().to_string()),
            ("RUST_LOG".into(), "warn".into()),
        ],
        log_dir: s.dir.join("logs"),
    });
    p.start();
    p
}

// ---- an agent with its owner's rights -----------------------------------

/// The same requests by `user:ada`, who holds plain grants, and by her
/// agent, in turn.
async fn rights(run: usize) -> Value {
    let s = setup(&format!("e19-rights-{run}"), 1, &[]).await;
    let admin = s.board.admin.clone();
    for v in ["read", "post"] {
        ok(admin
            .put(
                "/grants",
                &json!({"principal": "user:ada", "verb": v, "resource": "channel:work"}),
            )
            .await);
    }
    let ada = admin.with_token(&s.board.key("user:ada").await);
    ok(ada
        .put(
            "/agents/agent:ada/bot",
            &json!({"owner": "user:ada", "card": {"description": "bot", "skills": []}}),
        )
        .await);
    let bot = admin.with_token(&s.board.key("agent:ada/bot").await);
    let mut items = vec![];
    for i in 0..20 {
        let m = ok(admin
            .post(
                "/channels/work/messages",
                &json!({"text": format!("news {i}")}),
            )
            .await);
        items.push(
            json!({"agent": "agent:ada/bot", "item": m["id"], "kind": "post",
                          "urgency": "routine", "score": 0.5, "why": "rules"}),
        );
    }
    ok(admin.post("/route/items", &json!({"items": items})).await);
    let mut by: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for i in 0..1100 {
        for (who, api) in [("person", &ada), ("agent", &bot)] {
            let mut time = |what: &str, t: Instant| {
                if i >= 100 {
                    by.entry(format!("{what} by {who}"))
                        .or_default()
                        .push(t.elapsed().as_secs_f64());
                }
            };
            let t = Instant::now();
            ok(api
                .post(
                    "/channels/work/messages",
                    &json!({"text": format!("{who} {i}")}),
                )
                .await);
            time("post", t);
            let t = Instant::now();
            let f = ok(api.get("/feeds/agent:ada/bot?all=true").await);
            time("feed", t);
            assert_eq!(f["items"].as_array().map(Vec::len), Some(20), "a full feed");
            let t = Instant::now();
            ok(api.get("/channels/work/messages?limit=50").await);
            time("read 50", t);
        }
    }
    let out = by
        .iter()
        .map(|(k, v)| (k.clone(), dist(v)))
        .collect::<serde_json::Map<_, _>>();
    teardown(s).await;
    json!({"requests": out})
}

/// `POST /can` for `take`, with 0, 1, 10 and 100 policies that must be
/// weighed.
async fn can(run: usize) -> Value {
    let s = setup(&format!("e19-can-{run}"), 1, &[]).await;
    let mut out = serde_json::Map::new();
    let mut ids = vec![];
    for n in [0usize, 1, 10, 100] {
        let more = (ids.len()..n).map(|i| forbids(i, "load")).collect();
        ids.extend(put_policies(&s, more).await);
        assert_eq!(weighed(&s, "load/c0").await, n);
        let q = question("load/c0", ADMIN);
        let mut lat = vec![];
        for i in 0..1100 {
            let t = Instant::now();
            let v = ok(s.agents[0].post("/can", &q).await);
            if i >= 100 {
                lat.push(t.elapsed().as_secs_f64());
            }
            assert_eq!(v["decision"], true, "{v}");
        }
        out.insert(n.to_string(), dist(&lat));
    }
    teardown(s).await;
    json!({"policies": out})
}

// ---- the whole path -----------------------------------------------------

/// What the receiver got: the task, the event, when, and whether the
/// signature was right.
type Got = Arc<Mutex<Vec<(String, String, f64, bool)>>>;

async fn receiver(secret: Arc<std::sync::OnceLock<String>>) -> (String, Got) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = l.local_addr().unwrap();
    let got: Got = Arc::default();
    let g = got.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = l.accept().await else {
                continue;
            };
            let (g, secret) = (g.clone(), secret.clone());
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let (g, secret) = (g.clone(), secret.clone());
                    async move {
                        let at = now_secs();
                        let h = |n: &str| {
                            req.headers()
                                .get(n)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned()
                        };
                        let (id, ts, sig) = (
                            h("webhook-id"),
                            h("webhook-timestamp"),
                            h("webhook-signature"),
                        );
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        let key = WebhookSecret::from_whsec(secret.get().unwrap()).unwrap();
                        let good =
                            verify_standard(&key, &id, &ts, &sig, &body, at as i64, 300).is_ok();
                        let v: Value = serde_json::from_slice(&body).unwrap_or_default();
                        let task = v["data"]["subject"].as_str().unwrap_or("").to_owned();
                        g.lock().unwrap().push((task, id, at, good));
                        Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                            Bytes::from_static(b"ok"),
                        )))
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(sock), svc)
                    .await;
            });
        }
    });
    (format!("http://{addr}/in"), got)
}

const RUNNERS: usize = 2;
const SLOTS: usize = 4;
const WORKERS: usize = 4;

/// Signed deliveries to an inbound hook, each a task for one of four
/// agents; two real runners with sessions; a scripted agent (`bash`) that
/// notes its task and exits; the sender, to a receiver that checks the
/// signature. `--rates` of tasks a second, 20 s each.
async fn path(run: usize) -> Value {
    let copies: usize = arg_or("copies", 1);
    let s = setup(&format!("e19-path-{copies}-{run}"), copies, &[]).await;
    let admin = s.board.admin.clone();
    let ledger = s.dir.join("ledger");
    std::fs::write(&ledger, "").unwrap();
    let script = s.dir.join("agent.sh");
    std::fs::write(
        &script,
        "#!/bin/bash\ncat >/dev/null\necho \"$STAFET_TASK\" >>\"$E19_LEDGER\"\necho done\n",
    )
    .unwrap();
    let names: Vec<String> = (0..WORKERS).map(|i| format!("agent:path/w{i}")).collect();
    let mut hooks = vec![];
    for (i, n) in names.iter().enumerate() {
        ok(admin
            .put(
                &format!("/agents/{n}"),
                &json!({"owner": ADMIN, "card": {"description": "path", "skills": []},
                        "run": {"command": ["bash", script.display().to_string()]}}),
            )
            .await);
        let h = ok(admin
            .put(
                &format!("/hooks/in{i}"),
                &json!({"channel": format!("load/in{i}"), "makes": "task", "for": n,
                        "instructions": true, "scheme": "standard"}),
            )
            .await);
        hooks.push((
            h["key"].as_str().unwrap().to_owned(),
            h["secret"].as_str().unwrap().to_owned(),
        ));
    }
    let secret = Arc::new(std::sync::OnceLock::new());
    let (url, got) = receiver(secret.clone()).await;
    let sub = ok(admin
        .put(
            "/subscriptions/out",
            &json!({"url": url, "kinds": ["task.completed"], "under": "load"}),
        )
        .await);
    let key = sub["key"].as_str().or(sub["secret"].as_str());
    secret
        .set(key.expect("the subscription's key").to_owned())
        .unwrap();
    let mut procs = vec![helper(&s, true).await];
    for r in 0..RUNNERS {
        procs.push(runner(&s, &format!("r{r}"), &names, &ledger).await);
    }
    // Ready when a delivery has gone all the way round.
    let warm = deliver(&admin, &hooks[0], &format!("warm-{run}")).await;
    let waited = Instant::now();
    while !got.lock().unwrap().iter().any(|(t, ..)| *t == warm) {
        assert!(
            waited.elapsed() < Duration::from_secs(60),
            "the path never closed; see {}/logs",
            s.dir.display()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let mut out = serde_json::Map::new();
    for rate in numbers("rates", &[10, 50, 100, 200]) {
        let v = path_at(&s, &hooks, &got, &ledger, rate, run).await;
        eprintln!("path copies {copies} run {run} rate {rate}: {v}");
        out.insert(rate.to_string(), v);
    }
    for p in &mut procs {
        p.interrupt(Duration::from_secs(10)).await;
    }
    teardown(s).await;
    json!({"copies": copies, "rates": out})
}

async fn runner(s: &Setup, name: &str, agents: &[String], ledger: &Path) -> Proc {
    let slots = SLOTS.to_string();
    let mut args = vec![
        "runner",
        "init",
        name,
        "--isolation",
        "none",
        "--slots",
        &slots,
    ];
    for n in agents {
        args.extend(["--agent", n.as_str()]);
    }
    stafet(&s.board.home, &[], &args)
        .await
        .expect("runner init");
    let yaml = s.board.home.join("runners").join(name).join("runner.yaml");
    let mut text = std::fs::read_to_string(&yaml).unwrap();
    text.push_str("env: [E19_LEDGER]\n");
    std::fs::write(&yaml, text).unwrap();
    let mut p = Proc::new(Spec {
        name: format!("runner-{name}"),
        program: stafet_experiments::stafet_bin(),
        args: ["runner", "start", "--config", &yaml.display().to_string()]
            .map(str::to_owned)
            .to_vec(),
        env: vec![
            ("STAFET_HOME".into(), s.board.home.display().to_string()),
            ("E19_LEDGER".into(), ledger.display().to_string()),
        ],
        log_dir: s.dir.join("logs"),
    });
    p.start();
    p
}

/// One signed delivery; answers the task it made.
async fn deliver(api: &Api, hook: &(String, String), id: &str) -> String {
    let body = json!({"title": id}).to_string();
    let now = now_secs() as i64;
    let key = WebhookSecret::from_whsec(&hook.1).unwrap();
    let r = api
        .http()
        .post(format!("{}/v1/hooks/{}/deliver", api.base, hook.0))
        .header("content-type", "application/json")
        .header("webhook-id", id)
        .header("webhook-timestamp", now.to_string())
        .header(
            "webhook-signature",
            sign_standard(&key, id, now, body.as_bytes()),
        )
        .body(body)
        .send()
        .await
        .expect("a delivery");
    let status = r.status();
    let v: Value = r.json().await.unwrap_or_default();
    assert!(status.is_success(), "a delivery: {status} {v}");
    v["message"]
        .as_str()
        .unwrap_or_else(|| panic!("a delivery names its message: {v}"))
        .to_owned()
}

async fn path_at(
    s: &Setup,
    hooks: &[(String, String)],
    got: &Got,
    ledger: &Path,
    rate: u32,
    run: usize,
) -> Value {
    const SECS: u64 = 20;
    let load = load_average();
    let from = now_secs();
    let began = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / f64::from(rate)));
    let mut sends = vec![];
    let mut i = 0usize;
    while began.elapsed() < Duration::from_secs(SECS) {
        tick.tick().await;
        let (api, hook) = (s.board.admin.clone(), hooks[i % hooks.len()].clone());
        let id = format!("p-{run}-{rate}-{i}");
        sends.push(tokio::spawn(async move {
            let made = deliver(&api, &hook, &id).await;
            // One in ten is sent again, as senders do.
            if i.is_multiple_of(10) {
                assert_eq!(deliver(&api, &hook, &id).await, made, "a repeat");
            }
            made
        }));
        i += 1;
    }
    let mut made = vec![];
    for t in sends {
        made.push(t.await.expect("a delivery"));
    }
    let until = from + SECS as f64;
    // Everything finishes and its webhook lands, or two minutes pass.
    let waited = Instant::now();
    loop {
        let seen: std::collections::HashSet<String> = got
            .lock()
            .unwrap()
            .iter()
            .map(|(t, ..)| t.clone())
            .collect();
        if made.iter().all(|m| seen.contains(m)) || waited.elapsed() > Duration::from_secs(120) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let drained = waited.elapsed().as_secs_f64();
    let mut conn = PgConnection::connect(&s.board.db_url()).await.unwrap();
    let rows = sqlx::query(
        "select subject, kind, extract(epoch from at)::float8 as at from events
         where subject = any($1) and kind in ('task.created', 'task.claimed', 'task.completed')",
    )
    .bind(&made)
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let mut at: HashMap<(String, String), Vec<f64>> = HashMap::new();
    for r in rows {
        at.entry((r.get("subject"), r.get("kind")))
            .or_default()
            .push(r.get("at"));
    }
    let times = |id: &str, k: &str| {
        at.get(&(id.to_owned(), k.to_owned()))
            .cloned()
            .unwrap_or_default()
    };
    let starts = std::fs::read_to_string(ledger).unwrap_or_default();
    let mut started: HashMap<&str, usize> = HashMap::new();
    for l in starts.lines() {
        *started.entry(l.trim()).or_default() += 1;
    }
    let got = got.lock().unwrap();
    let (mut to_claim, mut to_done, mut out) = (vec![], vec![], vec![]);
    let (mut lost, mut twice, mut unsent, mut sent_twice, mut unsigned) = (0, 0, 0, 0, 0);
    let mut in_window = 0u64;
    for m in &made {
        let (c, l, d) = (
            times(m, "task.created"),
            times(m, "task.claimed"),
            times(m, "task.completed"),
        );
        if d.is_empty() {
            lost += 1;
            continue;
        }
        if d.len() > 1 || started.get(m.as_str()) != Some(&1) {
            twice += 1;
        }
        in_window += u64::from(d[0] <= until);
        to_claim.push(l[0] - c[0]);
        to_done.push(d[0] - c[0]);
        let landed: Vec<_> = got.iter().filter(|(t, ..)| t == m).collect();
        unsigned += landed.iter().filter(|(.., good)| !good).count();
        match landed.first() {
            None => unsent += 1,
            Some((_, _, t, _)) => out.push(t - d[0]),
        }
        if landed.len() > 1 {
            sent_twice += 1;
        }
    }
    let distinct: std::collections::HashSet<&String> = made.iter().collect();
    json!({
        "load_average": load, "delivered": made.len(), "tasks": distinct.len(),
        "completed": to_done.len(), "completed_per_s": in_window as f64 / SECS as f64,
        "drained_after_s": drained,
        "post_to_claim": dist(&to_claim), "post_to_done": dist(&to_done), "webhook_out": dist(&out),
        "lost": lost, "run_or_completed_twice": twice, "webhooks_missing": unsent,
        "webhooks_repeated": sent_twice, "webhooks_badly_signed": unsigned,
    })
}
