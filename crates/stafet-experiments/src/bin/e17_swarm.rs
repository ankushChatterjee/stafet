//! E17: a burst of tasks to eight identical workers, under different wave
//! rules. See `e17/README.md` (hypotheses H1 to H5 are stated there).
//!
//! `e17_swarm --name NAME [--cap N] [--tie R] [--load none|feed|all]
//! [--tasks 34] [--spread 20] [--seed 1] [--key-file F]`.
//!
//! A real Postgres, `stafet serve` and the ranker with the Gemini scorer as
//! processes; eight workers with one card and one claim at a time, who
//! claim whatever they can and take as long as the E15 piece took.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use stafet_experiments::{
    arg, arg_or,
    board::{Board, Options},
    proc::{Proc, Spec},
    run_dir,
    stats::percentile,
};

const CARD: &str = "A gridcalc worker: builds one Python module at a time, with its tests.";
const WORKERS: usize = 8;
/// What the E15 run's 17 pieces took, in seconds (claim to complete).
const DURATIONS: [u64; 17] = [
    7, 16, 16, 16, 17, 19, 36, 38, 43, 43, 45, 45, 48, 52, 57, 63, 136,
];
const PIECES: [&str; 18] = [
    "refs",
    "lexer",
    "nodes",
    "parser",
    "evaluator",
    "deps",
    "sheet",
    "format",
    "csvio",
    "cli",
    "readme",
    "math",
    "stats",
    "logic",
    "text",
    "lookup",
    "conditional",
    "dates",
];

#[derive(Clone, Debug)]
struct Ev {
    t: f64,
    agent: usize,
    task: String,
    what: &'static str,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

fn ok(r: Result<stafet_experiments::api::Answer, String>, what: &str) -> Value {
    let a = r.unwrap_or_else(|e| panic!("{what}: {e}"));
    assert!(a.ok(), "{what}: {} {}", a.status, a.body);
    a.body
}

#[tokio::main]
async fn main() {
    let name = arg("name").unwrap_or_else(|| "c0".into());
    let cap: u64 = arg_or("cap", 3);
    let tie: f64 = arg_or("tie", 1.0);
    let load = arg("load").unwrap_or_else(|| "none".into());
    let n_tasks: usize = arg_or("tasks", 34);
    let spread: f64 = arg_or("spread", 20.0);
    let seed: u64 = arg_or("seed", 1);
    let key_file = arg("key-file")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config/stafet/gemini.key"));
    let dir = run_dir(&format!("e17-{name}"));
    let channel = "swarms/gridcalc";

    let env = [
        ("STAFET_ROUTE_WAVE_SECS", "20".to_string()),
        ("STAFET_ROUTE_RETURN_SECS", "45".to_string()),
        ("STAFET_ROUTE_WAVE1_MAX", cap.to_string()),
        ("STAFET_ROUTE_TIE_RATIO", tie.to_string()),
        ("STAFET_ROUTE_LOAD", load.clone()),
        ("STAFET_SCORER_TOKENS_PER_MIN", "45000".to_string()),
    ];
    let mut board = Board::start(
        &dir,
        Options {
            copies: 1,
            env: &env,
            max_connections: 200,
            through_relay: false,
        },
    )
    .await;
    let admin = board.admin.clone();
    for (p, v) in [
        ("everyone", "read"),
        ("user:poster", "post"),
        ("user:poster", "manage"),
    ] {
        ok(
            admin
                .put(
                    "/grants",
                    &json!({"principal": p, "verb": v, "resource": "channel:swarms"}),
                )
                .await,
            "a grant",
        );
    }
    for i in 1..=WORKERS {
        ok(
            admin
                .put(
                    &format!("/agents/w{i}"),
                    &json!({
                        "owner": "user:poster",
                        "card": {"description": CARD},
                        "takes_from": ["user:poster"],
                        "limits": {"concurrent": 1},
                    }),
                )
                .await,
            "an agent",
        );
    }
    let poster = admin.with_token(&board.key("user:poster").await);
    let ranker_token = board.key("agent:ranker").await;
    std::fs::write(dir.join("ranker.token"), &ranker_token).unwrap();
    for (p, v) in [("agent:ranker", "read"), ("agent:ranker", "post")] {
        ok(
            admin
                .put(
                    "/grants",
                    &json!({"principal": p, "verb": v, "resource": "channel:helper"}),
                )
                .await,
            "a grant",
        );
    }
    let ranker_log = dir.join("ranker.jsonl");
    let cfg = format!(
        "url: {url}\nnotices: helper\nranker:\n  credential: {{ file: {d}/ranker.token }}\n  scorer: {{ gemini: {{ key_file: {k} }} }}\n  concurrent: 8\n  log: {log}\n",
        url = board.url,
        d = dir.display(),
        k = key_file.display(),
        log = ranker_log.display(),
    );
    std::fs::write(dir.join("helper.yaml"), cfg).unwrap();
    let mut helper = Proc::new(Spec {
        name: "helper".into(),
        program: stafet_experiments::stafet_bin(),
        args: vec![
            "helper".into(),
            "start".into(),
            "--config".into(),
            dir.join("helper.yaml").display().to_string(),
        ],
        env: vec![
            ("STAFET_HOME".into(), board.home.display().to_string()),
            ("RUST_LOG".into(), "warn".into()),
        ],
        log_dir: dir.join("logs"),
    });
    helper.start();
    // Ready once the ranker has written offers for a probe task.
    let waited = Instant::now();
    'ready: loop {
        assert!(
            waited.elapsed() < Duration::from_secs(90),
            "the ranker never wrote offers"
        );
        let probe = ok(
            poster
                .post("/tasks", &json!({"channel": channel, "text": "probe"}))
                .await,
            "a probe task",
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if admin
                .get(&format!("/route/tasks/{probe}/offers/1"))
                .await
                .is_ok_and(|r| r.ok())
            {
                ok(
                    admin
                        .post(&format!("/tasks/{probe}/cancel"), &json!({}))
                        .await,
                    "canceling the probe",
                );
                break 'ready;
            }
        }
        ok(
            admin
                .post(&format!("/tasks/{probe}/cancel"), &json!({}))
                .await,
            "canceling the probe",
        );
    }
    eprintln!(
        "{name}: ranker ready in {:.1} s",
        waited.elapsed().as_secs_f64()
    );

    // Workers.
    let t0 = Instant::now();
    let events: Arc<Mutex<Vec<Ev>>> = Arc::default();
    let took: Arc<Mutex<HashMap<String, u64>>> = Arc::default();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut handles = vec![];
    for w in 0..WORKERS {
        let api = admin.with_token(&board.key(&format!("agent:w{}", w + 1)).await);
        let (events, took, stop) = (events.clone(), took.clone(), stop.clone());
        handles.push(tokio::spawn(async move {
            let rec = |task: &str, what: &'static str| {
                events.lock().unwrap().push(Ev {
                    t: t0.elapsed().as_secs_f64(),
                    agent: w,
                    task: task.to_owned(),
                    what,
                });
            };
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let r = match api.post("/tasks/claim", &json!({"wait": 5})).await {
                    Ok(r) if r.ok() => r,
                    _ => {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        continue;
                    }
                };
                let Some(id) = r.body["task"]["id"].as_str().map(str::to_owned) else {
                    continue;
                };
                rec(&id, "claim");
                let attempt = api.with_token(r.body["token"].as_str().unwrap());
                let mut secs = None;
                for _ in 0..50 {
                    secs = took.lock().unwrap().get(&id).copied();
                    if secs.is_some() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let secs = secs.unwrap_or(20);
                // Renew while working, as an agent does.
                let mut left = secs as f64;
                while left > 0.0 {
                    let step = left.min(20.0);
                    tokio::time::sleep(Duration::from_secs_f64(step)).await;
                    left -= step;
                    if left > 0.0 {
                        let _ = attempt
                            .post(&format!("/tasks/{id}/renew"), &json!({}))
                            .await;
                    }
                }
                match attempt
                    .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                    .await
                {
                    Ok(r) if r.ok() => rec(&id, "complete"),
                    Ok(r) => eprintln!("w{} complete {id}: {} {}", w + 1, r.status, r.body),
                    Err(e) => eprintln!("w{} complete {id}: {e}", w + 1),
                }
            }
        }));
    }

    // The poster: the same durations and arrival times for a seed.
    let mut rng = fastrand::Rng::with_seed(seed);
    let mut secs: Vec<u64> = (0..n_tasks).map(|i| DURATIONS[i % 17]).collect();
    rng.shuffle(&mut secs);
    let mut at: Vec<f64> = (0..n_tasks).map(|_| rng.f64() * spread).collect();
    at.sort_by(f64::total_cmp);
    let mut posted: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    let p0 = Instant::now();
    for (i, (when, d)) in at.iter().zip(&secs).enumerate() {
        let wait = Duration::from_secs_f64(*when).saturating_sub(p0.elapsed());
        tokio::time::sleep(wait).await;
        let piece = PIECES[i % PIECES.len()];
        let body = json!({
            "channel": channel,
            "text": format!(
                "Build gridcalc/{piece}.py (new file) and tests/test_{piece}.py. Standard library only. Follow SPEC.md for {piece}, and run python3 -m unittest discover -s tests before you finish."
            ),
        });
        let id = ok(poster.post("/tasks", &body).await, "a task")["id"]
            .as_str()
            .unwrap()
            .to_owned();
        took.lock().unwrap().insert(id.clone(), *d);
        posted.insert(id, (t0.elapsed().as_secs_f64(), *d));
    }
    // Until every task completes, or a generous bound.
    let bound = Duration::from_secs(2400);
    loop {
        let done = events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.what == "complete")
            .count();
        if done >= n_tasks || t0.elapsed() > bound {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let end = t0.elapsed().as_secs_f64();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);

    // Offers per task, from the board.
    let mut wave1: Vec<Vec<String>> = vec![];
    for id in posted.keys() {
        if let Ok(r) = admin.get(&format!("/route/tasks/{id}/offers/1")).await
            && r.ok()
        {
            let v: Vec<String> = r.body["offers"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|o| o["wave"] == 1)
                        .map(|o| o["agent"].as_str().unwrap_or("?").to_owned())
                        .collect()
                })
                .unwrap_or_default();
            wave1.push(v);
        }
    }
    let ev = events.lock().unwrap().clone();
    let mut claim_at: HashMap<String, f64> = HashMap::new();
    for e in ev.iter().filter(|e| e.what == "claim") {
        claim_at.entry(e.task.clone()).or_insert(e.t);
    }
    let mut waits: Vec<f64> = posted
        .iter()
        .filter_map(|(id, (t, _))| claim_at.get(id).map(|c| c - t))
        .collect();
    waits.sort_by(f64::total_cmp);
    let mut used: BTreeMap<usize, usize> = BTreeMap::new();
    for e in ev.iter().filter(|e| e.what == "claim") {
        *used.entry(e.agent).or_default() += 1;
    }
    // Worker-seconds an idle worker spent while a task waited unclaimed.
    let mut idle_wait = 0.0;
    let mut busy_total = 0.0;
    let dt = 0.25;
    let mut t = 0.0;
    while t < end {
        let holding = (0..WORKERS)
            .filter(|w| {
                let mine: Vec<&Ev> = ev.iter().filter(|e| e.agent == *w && e.t <= t).collect();
                mine.last().is_some_and(|e| e.what == "claim")
            })
            .count();
        let waiting = posted
            .iter()
            .filter(|(id, (pt, _))| *pt <= t && claim_at.get(*id).is_none_or(|c| *c > t))
            .count();
        idle_wait += ((WORKERS - holding).min(waiting)) as f64 * dt;
        busy_total += holding as f64 * dt;
        t += dt;
    }
    let avg_wave1 = wave1.iter().map(Vec::len).sum::<usize>() as f64 / wave1.len().max(1) as f64;
    let mut freq: BTreeMap<String, usize> = BTreeMap::new();
    for w in &wave1 {
        for a in w {
            *freq.entry(a.clone()).or_default() += 1;
        }
    }
    let result = json!({
        "name": name, "cap": cap, "tie": tie, "load": load, "tasks": n_tasks,
        "completed": ev.iter().filter(|e| e.what == "complete").count(),
        "makespan": end,
        "workers_used": used.len(),
        "claims_by_worker": used.iter().map(|(w, n)| (format!("w{}", w + 1), n)).collect::<BTreeMap<_, _>>(),
        "wait_p50": percentile(&waits, 50.0), "wait_p90": percentile(&waits, 90.0),
        "wait_max": waits.last().copied().unwrap_or(0.0),
        "idle_while_waiting": idle_wait, "busy": busy_total,
        "utilization": busy_total / (WORKERS as f64 * end),
        "offers_per_task": avg_wave1, "wave1_by_agent": freq,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
    std::fs::write(dir.join("result.json"), result.to_string()).unwrap();
    for h in handles {
        h.abort();
    }
    helper.interrupt(Duration::from_secs(5)).await;
    board.stop().await;
}
