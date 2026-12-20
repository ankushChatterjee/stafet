//! E8: For You routing end to end. See `e8/HYPOTHESES.md`.
//!
//! `e8_route --scorer gemini|rules --spread SECS [--seed N] [--wave S]
//! [--return S] [--grace S] [--dataset DIR] [--key-file F] [--out F]`.
//!
//! A real Postgres, `stafet serve` and `stafet helper` (the ranker) as
//! processes; 40 harness agents claim with their own keys and act on the
//! dataset's recorded decision for each task. Every task is posted with no
//! `for`, so the ranker's offers decide who may claim it.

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

const DECISION_MS: u64 = 500;

#[derive(Clone, Debug)]
struct Ev {
    t: f64,
    agent: String,
    task: String,
    what: &'static str,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

/// `web/` and `web/storefront` as Stafet writes them.
fn channel(c: &str) -> String {
    c.trim_end_matches('/').to_owned()
}

fn read(p: &std::path::Path) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())),
    )
    .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn ok(r: Result<stafet_experiments::api::Answer, String>, what: &str) -> Value {
    let a = r.unwrap_or_else(|e| panic!("{what}: {e}"));
    assert!(a.ok(), "{what}: {} {}", a.status, a.body);
    a.body
}

#[tokio::main]
async fn main() {
    let scorer = arg("scorer").unwrap_or_else(|| "rules".into());
    let spread: f64 = arg_or("spread", 60.0);
    let seed: u64 = arg_or("seed", 1);
    let wave: u64 = arg_or("wave", 5);
    let ret: u64 = arg_or("return", 10);
    let grace: f64 = arg_or("grace", 90.0);
    let data = arg("dataset")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("codespace/board/prototypes/handoff"));
    let key_file = arg("key-file")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config/stafet/gemini.key"));
    let label = format!("{scorer}-s{}-seed{seed}", spread as u64);
    let dir = run_dir(&format!("e8-{label}"));
    let out = arg("out")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("result.json"));

    let directory = read(&data.join("dataset/directory.json"));
    let tasks = read(&data.join("dataset/tasks.json"));
    let truth = read(&data.join("_truth/truth.json"));
    let accept = read(&data.join("decisions/accept.json"));
    let agents: Vec<Value> = directory["agents"].as_array().unwrap().clone();
    let tasks: Vec<Value> = tasks.as_array().unwrap().clone();

    let mut env = vec![
        ("STAFET_ROUTE_WAVE_SECS", wave.to_string()),
        ("STAFET_ROUTE_RETURN_SECS", ret.to_string()),
        ("STAFET_SCORER_TOKENS_PER_MIN", "45000".to_string()),
    ];
    // The wave rules under test (E17), when the caller sets them.
    for k in [
        "STAFET_ROUTE_WAVE1_MAX",
        "STAFET_ROUTE_TIE_RATIO",
        "STAFET_ROUTE_LOAD",
    ] {
        if let Ok(v) = std::env::var(k) {
            env.push((k, v));
        }
    }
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

    // Public channels: everyone reads every top-level channel.
    let mut tops: Vec<String> = tasks
        .iter()
        .map(|t| channel(t["channel"].as_str().unwrap()))
        .map(|c| c.split('/').next().unwrap().to_owned())
        .collect();
    tops.sort();
    tops.dedup();
    for c in &tops {
        for (p, v) in [
            ("everyone", "read"),
            ("user:poster", "post"),
            ("user:poster", "manage"),
        ] {
            ok(
                admin
                    .put(
                        "/grants",
                        &json!({"principal": p, "verb": v, "resource": format!("channel:{c}")}),
                    )
                    .await,
                "a grant",
            );
        }
    }
    for a in &agents {
        let wants: Vec<Value> = a["takes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| json!({"channel": channel(t["channel"].as_str().unwrap()), "labels": t["labels"]}))
            .collect();
        let body = json!({
            "owner": "user:poster",
            "card": a["card"],
            "takes_from": ["user:poster"],
            "limits": {"concurrent": 1},
            "wants": wants,
        });
        ok(
            admin
                .put(&format!("/agents/{}", a["name"].as_str().unwrap()), &body)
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
    let scorer_yaml = match scorer.as_str() {
        "gemini" => format!("{{ gemini: {{ key_file: {} }} }}", key_file.display()),
        _ => "rules".into(),
    };
    let ranker_log = dir.join("ranker.jsonl");
    let cfg = format!(
        "url: {url}\nnotices: helper\nranker:\n  credential: {{ file: {d}/ranker.token }}\n  scorer: {scorer_yaml}\n  concurrent: 8\n  log: {log}\n",
        url = board.url,
        d = dir.display(),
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
    // Ready once it has written offers for a probe task.
    ok(
        admin
            .put("/agents/probe", &json!({"owner": "user:poster", "card": {"description": "probe"}, "takes_from": ["user:poster"]}))
            .await,
        "the probe agent",
    );
    // The ranker reads from the log's end when it first starts, so a
    // probe posted before it is up is never seen: post another until one
    // gets offers.
    let waited = Instant::now();
    'ready: loop {
        assert!(
            waited.elapsed() < Duration::from_secs(90),
            "the ranker never wrote offers"
        );
        let probe = ok(
            poster
                .post("/tasks", &json!({"channel": tops[0], "text": "probe"}))
                .await,
            "a probe task",
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let r = admin.get(&format!("/route/tasks/{probe}/offers/1")).await;
            if r.is_ok_and(|r| r.ok()) {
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
    ok(
        admin.delete("/agents/probe", &json!({})).await,
        "removing the probe agent",
    );
    eprintln!(
        "{label}: the ranker answered in {:.1} s",
        waited.elapsed().as_secs_f64()
    );

    // The agents.
    let t0 = Instant::now();
    let events: Arc<Mutex<Vec<Ev>>> = Arc::default();
    let ds_of: Arc<Mutex<HashMap<String, String>>> = Arc::default();
    let requests = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut handles = vec![];
    for a in &agents {
        let name = a["name"].as_str().unwrap().to_owned();
        let api = admin.with_token(&board.key(&format!("agent:{name}")).await);
        let table: HashMap<String, bool> = accept[&name]
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| (k.clone(), v.as_bool().unwrap_or(false)))
                    .collect()
            })
            .unwrap_or_default();
        let (events, ds_of, requests, stop) = (
            events.clone(),
            ds_of.clone(),
            requests.clone(),
            stop.clone(),
        );
        handles.push(tokio::spawn(async move {
            let rec = |task: &str, what: &'static str| {
                events.lock().unwrap().push(Ev {
                    t: t0.elapsed().as_secs_f64(),
                    agent: name.clone(),
                    task: task.to_owned(),
                    what,
                });
            };
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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
                let token = r.body["token"].as_str().unwrap().to_owned();
                let attempt = api.with_token(&token);
                tokio::time::sleep(Duration::from_millis(DECISION_MS)).await;
                let ds = ds_of.lock().unwrap().get(&id).cloned().unwrap_or_default();
                let yes = table.get(&ds).copied().unwrap_or(false);
                requests.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let (path, body, what) = if yes {
                    ("complete", json!({"text": "done"}), "complete")
                } else {
                    ("pass", json!({"reason": "not mine"}), "pass")
                };
                match attempt.post(&format!("/tasks/{id}/{path}"), &body).await {
                    Ok(r) if r.ok() => rec(&id, what),
                    Ok(r) => eprintln!("{name} {path} {id}: {} {}", r.status, r.body),
                    Err(e) => eprintln!("{name} {path} {id}: {e}"),
                }
            }
        }));
    }

    // The poster: arrivals uniform over the spread, the same for a seed.
    let mut rng = fastrand::Rng::with_seed(seed);
    let mut times: Vec<f64> = tasks.iter().map(|_| rng.f64() * spread).collect();
    times.sort_by(f64::total_cmp);
    let mut order: Vec<usize> = (0..tasks.len()).collect();
    rng.shuffle(&mut order);
    let mut created: BTreeMap<String, (String, f64)> = BTreeMap::new();
    let p0 = Instant::now();
    for (i, at) in order.iter().zip(&times) {
        let wait = Duration::from_secs_f64(*at).saturating_sub(p0.elapsed());
        tokio::time::sleep(wait).await;
        let t = &tasks[*i];
        let ds = t["id"].as_str().unwrap().to_owned();
        let body = json!({
            "channel": channel(t["channel"].as_str().unwrap()),
            "text": t["text"],
            "labels": t["labels"],
        });
        let r = ok(poster.post("/tasks", &body).await, "a task");
        let id = r["id"].as_str().unwrap().to_owned();
        ds_of.lock().unwrap().insert(id.clone(), ds.clone());
        created.insert(id, (ds, t0.elapsed().as_secs_f64()));
    }
    eprintln!(
        "{label}: posted {} tasks in {:.0} s",
        created.len(),
        p0.elapsed().as_secs_f64()
    );

    // Until every task is settled, or the grace after the last arrival.
    let until = Instant::now() + Duration::from_secs_f64(grace);
    let mut states: BTreeMap<String, Value> = BTreeMap::new();
    loop {
        let mut open = 0;
        for id in created.keys() {
            if states.get(id).is_some_and(settled) {
                continue;
            }
            let t = ok(admin.get(&format!("/tasks/{id}")).await, "a task");
            if !settled(&t) {
                open += 1;
            }
            states.insert(id.clone(), t);
        }
        if open == 0 || Instant::now() > until {
            eprintln!("{label}: {open} unsettled at the end");
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let run_s = t0.elapsed().as_secs_f64();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for h in handles {
        let _ = tokio::time::timeout(Duration::from_secs(10), h).await;
    }
    helper.interrupt(Duration::from_secs(5)).await;

    let result = measure(
        &label,
        &created,
        &states,
        &events.lock().unwrap(),
        &truth,
        &ranker_log,
        run_s,
        requests.load(std::sync::atomic::Ordering::Relaxed),
    );
    std::fs::write(&out, serde_json::to_string_pretty(&result).unwrap()).unwrap();
    println!(
        "{}",
        serde_json::to_string_pretty(&result["summary"]).unwrap()
    );
    eprintln!("wrote {}", out.display());
    board.stop().await;
    board.pg.destroy();
}

fn settled(t: &Value) -> bool {
    matches!(
        t["state"].as_str(),
        Some("completed" | "failed" | "canceled")
    ) || (t["state"] == "blocked" && t["hold"]["kind"] == "returned")
}

#[allow(clippy::too_many_arguments)]
fn measure(
    label: &str,
    created: &BTreeMap<String, (String, f64)>,
    states: &BTreeMap<String, Value>,
    events: &[Ev],
    truth: &Value,
    ranker_log: &std::path::Path,
    run_s: f64,
    requests: u64,
) -> Value {
    let owners = |ds: &str| -> Vec<String> {
        truth[ds]["owners"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|o| o.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut classes: BTreeMap<&str, u32> = BTreeMap::new();
    let mut by_category: BTreeMap<String, BTreeMap<&str, u32>> = BTreeMap::new();
    let mut to_owner = vec![];
    let mut non_owner_claims = 0;
    let mut passes = 0;
    let mut claims = 0;
    let mut rows = vec![];
    for (id, (ds, at)) in created {
        let t = &states[id];
        let own = owners(ds);
        let by = t["holder"]["agent"]
            .as_str()
            .or(t["completed_by"].as_str())
            .map(|s| s.trim_start_matches("agent:").to_owned());
        let completer = events
            .iter()
            .find(|e| e.task == *id && e.what == "complete")
            .map(|e| e.agent.clone())
            .or(by);
        let class = match t["state"].as_str() {
            Some("completed") if completer.as_ref().is_some_and(|c| own.contains(c)) => "valid",
            Some("completed") => "wrong",
            Some("blocked") if t["hold"]["kind"] == "returned" => {
                if own.is_empty() {
                    "person, right"
                } else {
                    "person, wrong"
                }
            }
            _ => "stuck",
        };
        *classes.entry(class).or_default() += 1;
        let cat = truth[ds]["category"].as_str().unwrap_or("?").to_owned();
        *by_category
            .entry(cat)
            .or_default()
            .entry(class)
            .or_default() += 1;
        let mine: Vec<&Ev> = events.iter().filter(|e| e.task == *id).collect();
        claims += mine.iter().filter(|e| e.what == "claim").count();
        passes += mine.iter().filter(|e| e.what == "pass").count();
        non_owner_claims += mine
            .iter()
            .filter(|e| e.what == "claim" && !own.contains(&e.agent))
            .count();
        if let Some(e) = mine
            .iter()
            .find(|e| e.what == "claim" && own.contains(&e.agent))
        {
            to_owner.push(e.t - at);
        }
        rows.push(json!({"id": id, "ds": ds, "at": at, "class": class, "owners": own,
            "claims": mine.iter().filter(|e| e.what == "claim").map(|e| &e.agent).collect::<Vec<_>>(),
            "tried": t["tried"], "revision": t["revision"]}));
    }

    // The ranker's own log: what it decided for each task, and its cost.
    let mut log: Vec<Value> = std::fs::read_to_string(ranker_log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    log.retain(|l| l["kind"] == "task");
    let ds_of: HashMap<&str, &str> = created
        .iter()
        .map(|(k, (d, _))| (k.as_str(), d.as_str()))
        .collect();
    let (mut top1, mut wave1, mut scored_owned, mut ruled_owned, mut ruled_wave1) = (0, 0, 0, 0, 0);
    // An owner in a wave 1 of at most 3: the ranker narrowed it.
    let (mut focused, mut ruled_focused) = (0, 0);
    let mut wave1_sizes = vec![];
    let (mut other_person, mut other_owned, mut person_scored) = (0, 0, 0);
    let mut why: BTreeMap<String, u32> = BTreeMap::new();
    let mut tokens = vec![];
    let mut ms = vec![];
    for l in &log {
        let Some(ds) = l["id"].as_str().and_then(|i| ds_of.get(i)) else {
            continue;
        };
        let own = owners(ds);
        let w = l["why"].as_str().unwrap_or("?").to_owned();
        *why.entry(w.clone()).or_default() += 1;
        let in_wave1 = l["wave1"].as_array().is_some_and(|a| {
            a.iter()
                .any(|x| x.as_str().is_some_and(|x| own.iter().any(|o| o == x)))
        });
        let first = l["top"][0][0].as_str().unwrap_or("");
        let size = l["wave1"].as_array().map_or(0, Vec::len);
        let narrow = in_wave1 && size <= 3;
        if !own.is_empty() {
            wave1_sizes.push(size as f64);
        }
        let other = l["other"].as_f64().unwrap_or(0.0);
        if w == "scorer" {
            tokens.push(l["tokens"].as_f64().unwrap_or(0.0));
            ms.push(l["ms"].as_f64().unwrap_or(0.0));
            if own.is_empty() {
                person_scored += 1;
                other_person += u32::from(other >= 0.6);
            } else {
                scored_owned += 1;
                top1 += u32::from(own.iter().any(|o| o == first));
                wave1 += u32::from(in_wave1);
                focused += u32::from(narrow);
                other_owned += u32::from(other >= 0.6);
            }
        } else if w == "rules" && !own.is_empty() {
            ruled_owned += 1;
            ruled_wave1 += u32::from(in_wave1);
            ruled_focused += u32::from(narrow);
        }
    }
    let total_tokens: f64 = tokens.iter().sum();
    let mut sorted = to_owner.clone();
    sorted.sort_by(f64::total_cmp);
    let summary = json!({
        "run": label,
        "run_s": (run_s * 10.0).round() / 10.0,
        "classes": classes,
        "by_category": by_category,
        "s_to_owner_claim": {"median": percentile(&sorted, 50.0), "p90": percentile(&sorted, 90.0), "n": sorted.len()},
        "claims": claims, "passes": passes, "non_owner_claims": non_owner_claims,
        "agent_requests_per_task": requests as f64 / created.len() as f64,
        "ranker": {
            "decisions": why,
            "scored_owned": scored_owned, "top1_owner": top1, "owner_in_wave1": wave1,
            "owner_in_wave1_of_3_or_fewer": focused,
            "ruled_owned": ruled_owned, "ruled_owner_in_wave1": ruled_wave1,
            "ruled_owner_in_wave1_of_3_or_fewer": ruled_focused,
            "wave1_size_owned": {"median": percentile(&wave1_sizes, 50.0), "p90": percentile(&wave1_sizes, 90.0)},
            "person_scored": person_scored, "other_ge_0_6_person": other_person,
            "other_ge_0_6_owned": other_owned,
            "tokens_total": total_tokens,
            "tokens_per_scored_task": if tokens.is_empty() { 0.0 } else { total_tokens / tokens.len() as f64 },
            "scorer_ms_median": percentile(&ms, 50.0),
        },
    });
    json!({"summary": summary, "tasks": rows, "ranker_log": log})
}
