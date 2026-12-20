//! E10: real agents on real tasks, routed by Gemini, watched live. See
//! `e10/README.md`.
//!
//! `e10_real [--keep SECS] [--limit SECS] [--key-file F]`.
//!
//! Starts a real Postgres, `stafet serve` and `stafet helper` (the ranker,
//! Gemini Decision 2), registers `e10/plan.json`'s agents (the real ones run
//! elsewhere, as models; the decoys never run), and copies `e10/acme-cart`
//! to the run folder's `work/`, a git repository. Each real agent gets a
//! folder with `env` (its URL, token and state folder) to source.
//!
//! It writes `ready` (the URL), then waits for a file `go` in the run
//! folder before posting: the tasks 20 s apart, the posts at their times,
//! and a post marked `after_claimed` once its task has been held 15 s by
//! one agent. It writes `status.json` as it goes, and `result.json` when
//! every task is settled or `--limit` runs out.

use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use stafet_experiments::{
    arg, arg_or,
    board::{Board, Options},
    proc::{Proc, Spec},
    run_dir,
};

fn ok(r: Result<stafet_experiments::api::Answer, String>, what: &str) -> Value {
    let a = r.unwrap_or_else(|e| panic!("{what}: {e}"));
    assert!(a.ok(), "{what}: {} {}", a.status, a.body);
    a.body
}

fn settled(t: &Value) -> bool {
    matches!(
        t["state"].as_str(),
        Some("completed" | "failed" | "canceled")
    ) || (t["state"] == "blocked" && t["hold"]["kind"] == "returned")
}

#[tokio::main]
async fn main() {
    let keep: u64 = arg_or("keep", 1800);
    let limit: u64 = arg_or("limit", 1800);
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let key_file = arg("key-file")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config/stafet/gemini.key"));
    let exp: String = arg("exp").unwrap_or_else(|| "e10".into());
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(&exp);
    let plan: Value =
        serde_json::from_str(&std::fs::read_to_string(here.join("plan.json")).unwrap()).unwrap();
    let dir = run_dir(&format!("{exp}-real"));
    // Agents a lead may give tasks to take tasks from it as from people.
    let lead: Option<String> = plan["lead"].as_str().map(|l| format!("agent:{l}"));

    // The project, as a git repository the agents work in.
    let work = dir.join("work");
    let st = std::process::Command::new("cp")
        .args(["-R"])
        .arg(here.join("acme-cart"))
        .arg(&work)
        .status()
        .unwrap();
    assert!(st.success());
    for args in [
        vec!["init", "-q"],
        vec!["add", "-A"],
        vec![
            "-c",
            "user.name=e10",
            "-c",
            "user.email=e10@example.invalid",
            "commit",
            "-qm",
            "seed",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(&args)
                .current_dir(&work)
                .status()
                .unwrap()
                .success()
        );
    }

    let env = [
        ("STAFET_ROUTE_WAVE_SECS", "20".to_string()),
        ("STAFET_ROUTE_RETURN_SECS", "45".to_string()),
        ("STAFET_ROUTE_OFFLINE_WAIT_SECS", "30".to_string()),
    ];
    let mut board = Board::start(
        &dir,
        Options {
            copies: 1,
            env: &env,
            max_connections: 50,
            through_relay: false,
        },
    )
    .await;
    let admin = board.admin.clone();
    std::fs::write(dir.join("admin.token"), admin.token()).unwrap();
    ok(
        admin
            .put(
                "/route/budget/settings",
                &json!({"tokens_per_minute": 45_000, "requests_per_second": 200, "tokens_per_day": 500_000}),
            )
            .await,
        "the scorer's budget",
    );

    let people: Vec<String> = plan["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap().to_owned())
        .collect();
    for c in ["shop", "general"] {
        ok(
            admin
                .put("/grants", &json!({"principal": "everyone", "verb": "read", "resource": format!("channel:{c}")}))
                .await,
            "a grant",
        );
        for p in &people {
            ok(
                admin
                    .put("/grants", &json!({"principal": p, "verb": "post", "resource": format!("channel:{c}")}))
                    .await,
                "a grant",
            );
        }
    }
    let mut speakers = HashMap::new();
    for p in &people {
        speakers.insert(p.clone(), admin.with_token(&board.key(p).await));
    }
    let mut takes_from = people.clone();
    takes_from.extend(lead.clone());
    for a in plan["agents"].as_array().unwrap() {
        let name = a["name"].as_str().unwrap();
        let me = format!("agent:{name}");
        // A lead never takes its own tasks.
        let from: Vec<&String> = takes_from.iter().filter(|p| **p != me).collect();
        ok(
            admin
                .put(
                    &format!("/agents/{name}"),
                    &json!({
                        "owner": "user:poster",
                        "card": {"description": a["about"]},
                        "takes_from": from,
                        "limits": {"concurrent": 1},
                    }),
                )
                .await,
            "an agent",
        );
        if a["real"] == true {
            // A real agent may post in the shop: a lead makes tasks there,
            // and anyone may ask or answer.
            ok(
                admin
                    .put("/grants", &json!({"principal": format!("agent:{name}"), "verb": "post", "resource": "channel:shop"}))
                    .await,
                "a grant",
            );
            let d = dir.join("agents").join(name);
            std::fs::create_dir_all(d.join("home")).unwrap();
            // What only the lead is given: the spec it delivers.
            if lead.as_deref() == Some(format!("agent:{name}").as_str()) {
                for f in plan["lead_files"].as_array().into_iter().flatten() {
                    let f = f.as_str().unwrap();
                    std::fs::copy(here.join(f), d.join(f)).unwrap();
                }
            }
            let token = board.key(&format!("agent:{name}")).await;
            std::fs::write(
                d.join("env"),
                format!(
                    "export STAFET_URL={}\nexport STAFET_TOKEN={token}\nexport STAFET_HOME={}\nexport PATH={}:$PATH\n",
                    board.url,
                    d.join("home").display(),
                    stafet_experiments::stafet_bin().parent().unwrap().display(),
                ),
            )
            .unwrap();
        }
    }

    let ranker_token = board.key("agent:ranker").await;
    std::fs::write(dir.join("ranker.token"), &ranker_token).unwrap();
    let ranker_log = dir.join("ranker.jsonl");
    std::fs::write(
        dir.join("helper.yaml"),
        format!(
            "url: {url}\nranker:\n  credential: {{ file: {d}/ranker.token }}\n  scorer: {{ gemini: {{ key_file: {k} }} }}\n  concurrent: 8\n  log: {log}\n",
            url = board.url,
            d = dir.display(),
            k = key_file.display(),
            log = ranker_log.display(),
        ),
    )
    .unwrap();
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
    // Ready once the ranker puts a mention in a feed.
    let poster = speakers[&people[0]].clone();
    let waited = Instant::now();
    'ready: loop {
        assert!(
            waited.elapsed() < Duration::from_secs(90),
            "the ranker never answered"
        );
        let probe = ok(
            poster
                .post(
                    "/channels/general/messages",
                    &json!({"text": "@data-analyst are you there?"}),
                )
                .await,
            "a probe",
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let f = ok(
                admin.get("/feeds/agent:data-analyst?all=true").await,
                "a feed",
            );
            if f["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["item"] == probe.as_str())
            {
                break 'ready;
            }
        }
    }
    std::fs::write(dir.join("ready"), &board.url).unwrap();
    eprintln!(
        "e10: ready at {}/#/routing; run folder {}",
        board.url,
        dir.display()
    );
    eprintln!("e10: waiting for {}", dir.join("go").display());
    while !dir.join("go").exists() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    // Tasks 20 s apart; posts at their times, or once their task is held.
    let t0 = Instant::now();
    let tasks = plan["tasks"].as_array().unwrap();
    let mut posts: Vec<Value> = plan["posts"].as_array().unwrap().clone();
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut posted: Vec<Value> = vec![];
    let mut held_since: HashMap<String, (String, Instant)> = HashMap::new();
    // Tasks the agents made, by id, and when the nth was first claimed.
    let mut made: BTreeMap<String, Value> = BTreeMap::new();
    let mut claimed_made: Vec<(String, Instant)> = vec![];
    let mut next_task = 0;
    let deadline = Instant::now() + Duration::from_secs(limit);
    // The hidden tests against the shared folder, every 10 s.
    let mut progress: Vec<Value> = vec![];
    let mut graded_at = -10.0;
    let acceptance = here.join("acceptance/test_acceptance.py");
    let end_file = plan["end"].as_str() == Some("finished");
    loop {
        let now = t0.elapsed().as_secs_f64();
        if acceptance.exists() && now - graded_at >= 10.0 {
            graded_at = now;
            let (work, grade, acc) = (dir.join("work"), dir.join("grade"), acceptance.clone());
            let (passed, total, suite) =
                tokio::task::spawn_blocking(move || grade_now(&work, &grade, &acc))
                    .await
                    .unwrap();
            progress.push(json!({"t": now, "passed": passed, "total": total, "suite": suite}));
        }
        if next_task < tasks.len() && now >= next_task as f64 * 20.0 {
            let t = &tasks[next_task];
            let who = &speakers[t["author"].as_str().unwrap()];
            let r = ok(
                who.post(
                    "/tasks",
                    &json!({"channel": t["channel"], "text": t["text"]}),
                )
                .await,
                "a task",
            );
            ids.insert(
                t["key"].as_str().unwrap().to_owned(),
                r["id"].as_str().unwrap().to_owned(),
            );
            eprintln!("e10: {:>5.0}s posted {}", now, t["key"]);
            next_task += 1;
        }
        // Task states, and who has held each for how long.
        let mut states = BTreeMap::new();
        for (k, id) in &ids {
            let t = ok(admin.get(&format!("/tasks/{id}")).await, "a task");
            let holder = t["holder"]["agent"].as_str().map(str::to_owned);
            match (t["state"].as_str(), holder) {
                (Some("claimed"), Some(h)) => {
                    let e = held_since
                        .entry(k.clone())
                        .or_insert((h.clone(), Instant::now()));
                    if e.0 != h {
                        *e = (h, Instant::now());
                    }
                }
                _ => {
                    held_since.remove(k);
                }
            }
            states.insert(k.clone(), t);
        }
        let listed = ok(admin.get("/tasks?state=all&limit=100").await, "the tasks");
        for t in listed["tasks"].as_array().unwrap() {
            let id = t["id"].as_str().unwrap().to_owned();
            if ids.values().any(|v| *v == id) {
                continue;
            }
            let held = t["holder"].is_object() || t["state"] == "completed";
            if held && !claimed_made.iter().any(|(i, _)| *i == id) {
                claimed_made.push((id.clone(), Instant::now()));
            }
            made.insert(id, t.clone());
        }
        let mut i = 0;
        while i < posts.len() {
            let p = &posts[i];
            let due = match (
                p["at"].as_f64(),
                p["after_claimed"].as_str(),
                p["after_claims"].as_u64(),
            ) {
                (Some(at), _, _) => now >= at,
                (None, Some(k), _) => held_since
                    .get(k)
                    .is_some_and(|(_, since)| since.elapsed() >= Duration::from_secs(15)),
                (None, None, Some(n)) => claimed_made
                    .get(n as usize - 1)
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_secs(15)),
                _ => true,
            };
            if !due {
                i += 1;
                continue;
            }
            let p = posts.remove(i);
            let who = &speakers[p["author"].as_str().unwrap()];
            let r = ok(
                who.post(
                    &format!("/channels/{}/messages", p["channel"].as_str().unwrap()),
                    &json!({"text": p["text"]}),
                )
                .await,
                "a post",
            );
            eprintln!("e10: {:>5.0}s posted {}", now, p["key"]);
            posted.push(json!({"post": p, "id": r["id"], "at": now,
                "holder": p["after_claimed"].as_str().and_then(|k| held_since.get(k)).map(|h| h.0.clone())}));
        }
        let status = json!({
            "elapsed": now,
            "tasks": states.iter().map(|(k, t)| (k.clone(), json!({
                "id": t["id"], "state": t["state"], "holder": t["holder"]["agent"],
                "tried": t["tried"], "by": t["outcome"]["by"], "hold": t["hold"]["kind"],
            }))).collect::<BTreeMap<_, _>>(),
            "posted": posted,
            "progress": progress,
            "made": made.values().map(|t| json!({
                "id": t["id"], "title": t["title"], "state": t["state"], "owner": t["owner"],
                "assignee": t["assignee"], "holder": t["holder"]["agent"], "tried": t["tried"],
                "needs": t["needs"], "by": t["outcome"]["by"], "hold": t["hold"],
            })).collect::<Vec<_>>(),
        });
        std::fs::write(
            dir.join("status.json"),
            serde_json::to_string_pretty(&status).unwrap(),
        )
        .unwrap();
        // A lead may finish the root before its subtasks exist: give it time.
        let all = if end_file {
            posts.is_empty()
                && dir.join("finished").exists()
                && (made.values().all(settled) || now > 60.0 + finished_seen(&dir))
        } else {
            next_task == tasks.len()
                && now > 150.0
                && states.values().all(settled)
                && made.values().all(settled)
                && posts.is_empty()
        };
        if all || Instant::now() > deadline {
            eprintln!(
                "e10: {} after {:.0} s",
                if all { "all settled" } else { "out of time" },
                now
            );
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    // Every feed item, from the board's table.
    use sqlx::{Connection, Row};
    let mut conn = sqlx::PgConnection::connect(&board.db_url()).await.unwrap();
    let rows = sqlx::query(
        "select f.agent, replace(m.id::text, '-', '') as item, f.kind, f.score, f.why, f.urgency, f.state,
                to_char(f.created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') as at,
                to_char(f.read_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') as read_at,
                replace(f.about::text, '-', '') as about
         from feed_items f join messages m on m.id = f.item order by f.id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "agent": r.get::<String, _>("agent"),
                "item": format!("msg_{}", r.get::<String, _>("item")),
                "kind": r.get::<String, _>("kind"), "score": r.get::<f64, _>("score"),
                "why": r.get::<String, _>("why"), "urgency": r.get::<String, _>("urgency"),
                "state": r.get::<String, _>("state"),
                "at": r.get::<String, _>("at"), "read_at": r.get::<Option<String>, _>("read_at"),
                "about": r.get::<Option<String>, _>("about").map(|a| format!("msg_{a}")),
            })
        })
        .collect();
    let offers: Vec<Value> = sqlx::query(
        "select replace(task::text, '-', '') as task, revision, agent, score, wave,
                to_char(visible_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') as visible_at
         from route_offers order by task, revision, wave, score desc",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap()
    .iter()
    .map(|r| {
        json!({
            "task": format!("msg_{}", r.get::<String, _>("task")),
            "revision": r.get::<i64, _>("revision"), "agent": r.get::<String, _>("agent"),
            "score": r.get::<f64, _>("score"), "wave": r.get::<i32, _>("wave"),
            "visible_at": r.get::<String, _>("visible_at"),
        })
    })
    .collect();
    let status: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).unwrap()).unwrap();
    let spend = ok(admin.get("/route/budget").await, "the budget");
    let result = json!({"status": status, "feed_items": items, "offers": offers, "budget": spend});
    std::fs::write(
        dir.join("result.json"),
        serde_json::to_string_pretty(&result).unwrap(),
    )
    .unwrap();
    eprintln!("e10: wrote {}", dir.join("result.json").display());
    std::fs::write(dir.join("done"), "").unwrap();

    eprintln!("e10: keeping the board up {keep} s");
    let until = Instant::now() + Duration::from_secs(keep);
    while Instant::now() < until && !dir.join("stop").exists() {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    helper.interrupt(Duration::from_secs(5)).await;
    board.stop().await;
    board.pg.destroy();
}

/// Seconds into the run when `finished` appeared, from its mtime.
fn finished_seen(dir: &std::path::Path) -> f64 {
    let made = |p: &std::path::Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    match (made(&dir.join("go")), made(&dir.join("finished"))) {
        (Some(go), Some(f)) => f.duration_since(go).map(|d| d.as_secs_f64()).unwrap_or(0.0),
        _ => f64::MAX / 2.0,
    }
}

/// The hidden tests on a copy of the shared folder: (passed, total, and
/// whether the project's own suite passes).
fn grade_now(
    work: &std::path::Path,
    grade: &std::path::Path,
    acc: &std::path::Path,
) -> (u64, u64, bool) {
    use std::process::Command;
    let _ = std::fs::remove_dir_all(grade);
    if !Command::new("cp")
        .arg("-R")
        .arg(work)
        .arg(grade)
        .status()
        .is_ok_and(|s| s.success())
    {
        return (0, 0, false);
    }
    let _ = std::fs::copy(acc, grade.join("tests/test_acceptance.py"));
    let out = Command::new("python3")
        .args(["-m", "unittest", "-v", "tests.test_acceptance"])
        .current_dir(grade)
        .output();
    let (mut passed, mut total) = (0, 0);
    if let Ok(o) = out {
        let s = String::from_utf8_lossy(&o.stderr);
        for l in s.lines() {
            if l.starts_with("test_") && l.contains(" ... ") {
                total += 1;
                if l.ends_with(" ... ok") {
                    passed += 1;
                }
            }
        }
    }
    let _ = std::fs::remove_file(grade.join("tests/test_acceptance.py"));
    let suite = Command::new("python3")
        .args(["-m", "unittest", "discover", "-s", "tests"])
        .current_dir(grade)
        .output()
        .is_ok_and(|o| o.status.success());
    (passed, total, suite)
}
