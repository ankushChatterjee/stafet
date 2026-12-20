//! E14: an orchestrator's swarm on channels it makes. See `e14/README.md`.
//!
//! `e14_real [--scenario e14|e15] [--keep SECS] [--limit SECS] [--key-file F]`.
//!
//! The scenario's folder holds `scenario.json`, the starting repository
//! (`repo`, `acme-cart` by default), and either `acceptance/test_acceptance.py`
//! or a `grade.py` that prints one JSON line of results, by area. CI, noise,
//! decoys and manager changes are each optional: E15 has none of them.
//!
//! Starts a real Postgres, `stafet serve` and `stafet helper` (the ranker),
//! and reads `e14/scenario.json`. The orchestrator may manage channels
//! under `swarms/`; it makes its swarm's channel and chooses its settings.
//! Workers take work from no one until they join a channel. Their owner,
//! `user:owner`, stands in for their runner: once the orchestrator writes
//! a channel's path or `stafet://` address to the run folder's `swarm`
//! file, the harness joins every worker to it, as `stafet join` would.
//!
//! People never post. The manager's changes go to the orchestrator's own
//! session, outside the board: the harness writes `due/<KEY>` when each is
//! due, for whoever runs the experiment to send. Webhooks post in `#ci`
//! (the project's own suite, whenever its result changes) and `#ops`.
//!
//! It writes `ready`, waits for `go`, grades every 10 s, writes
//! `status.json` as it goes, and `result.json` and `done` once the
//! orchestrator writes `finished` and every task settles (or 60 s pass).

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde_json::{Value, json};
use stafet_experiments::{
    api::Api,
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

const OWNER: &str = "user:owner";
const MANAGER: &str = "user:manager";

/// A webhook: its URL key and secret.
struct Hook {
    key: String,
    secret: String,
}

async fn deliver(api: &Api, h: &Hook, id: &str, payload: &Value) -> Result<(), String> {
    let url = format!("{}/v1/hooks/{}/deliver", api.base, h.key);
    let r = api
        .http()
        .post(&url)
        .header("x-hook-token", &h.secret)
        .header("webhook-id", id)
        .json(payload)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if r.status().is_success() {
        Ok(())
    } else {
        Err(format!("{}", r.status()))
    }
}

#[tokio::main]
async fn main() {
    let keep: u64 = arg_or("keep", 1800);
    let limit: u64 = arg_or("limit", 2700);
    let home = PathBuf::from(std::env::var("HOME").unwrap());
    let key_file = arg("key-file")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config/stafet/gemini.key"));
    let scenario: String = arg_or("scenario", "e14".to_string());
    let here = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(&scenario);
    let sc: Value =
        serde_json::from_str(&std::fs::read_to_string(here.join("scenario.json")).unwrap())
            .unwrap();
    let dir = run_dir(&format!("{scenario}-real"));
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();

    let work = dir.join("work");
    assert!(
        std::process::Command::new("cp")
            .arg("-R")
            .arg(here.join(sc["repo"].as_str().unwrap_or("acme-cart")))
            .arg(&work)
            .status()
            .unwrap()
            .success()
    );
    for args in [
        vec!["init", "-q"],
        vec!["add", "-A"],
        vec![
            "-c",
            "user.name=e14",
            "-c",
            "user.email=e14@example.invalid",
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
    let grant = |p: &str, v: &str, r: &str| {
        let admin = admin.clone();
        let body = json!({"principal": p, "verb": v, "resource": r});
        async move { ok(admin.put("/grants", &body).await, "a grant") }
    };
    // Everyone reads the bespoke channels; the orchestrator makes swarms.
    for c in ["ci", "ops"] {
        grant("everyone", "read", &format!("channel:{c}")).await;
    }
    let orch = sc["orchestrator"]["name"].as_str().unwrap().to_owned();
    grant(&format!("agent:{orch}"), "manage", "channel:swarms").await;

    // Webhooks.
    let mut hooks: BTreeMap<String, Hook> = BTreeMap::new();
    let mut hook_channels: Vec<(&str, &str)> = match sc["ci"]["author"].as_str() {
        Some(a) => vec![(a, "ci")],
        None => vec![],
    };
    for n in sc["noise"].as_array().into_iter().flatten() {
        hook_channels.push((
            n["author"].as_str().unwrap(),
            n["channel"].as_str().unwrap(),
        ));
    }
    for (name, channel) in hook_channels {
        if hooks.contains_key(name) {
            continue;
        }
        let h = ok(
            admin
                .put(
                    &format!("/hooks/{name}"),
                    &json!({"channel": channel, "makes": "post", "scheme": "token"}),
                )
                .await,
            "a hook",
        );
        hooks.insert(
            name.to_owned(),
            Hook {
                key: h["key"].as_str().unwrap().to_owned(),
                secret: h["secret"].as_str().unwrap().to_owned(),
            },
        );
    }

    // Agents. The orchestrator takes work from its manager; workers from
    // no one until they join; decoys from their owner.
    let bin_dir = stafet_experiments::stafet_bin()
        .parent()
        .unwrap()
        .display()
        .to_string();
    let write_env = async |name: &str| {
        let d = dir.join("agents").join(name);
        std::fs::create_dir_all(d.join("home")).unwrap();
        let token = board.key(&format!("agent:{name}")).await;
        std::fs::write(
            d.join("env"),
            format!(
                "export STAFET_URL={}\nexport STAFET_TOKEN={token}\nexport STAFET_HOME={}\nexport PATH={bin_dir}:$PATH\n",
                board.url,
                d.join("home").display(),
            ),
        )
        .unwrap();
        d
    };
    let put_agent = |name: &str, owner: &str, about: &Value, from: Value| {
        let admin = admin.clone();
        let body = json!({"owner": owner, "card": {"description": about},
                          "takes_from": from, "limits": {"concurrent": 1}});
        let path = format!("/agents/{name}");
        async move { ok(admin.put(&path, &body).await, "an agent") }
    };
    put_agent(
        &orch,
        MANAGER,
        &sc["orchestrator"]["about"],
        json!([MANAGER]),
    )
    .await;
    let d = write_env(&orch).await;
    std::fs::copy(here.join("SPEC.md"), d.join("SPEC.md")).unwrap();
    let workers: Vec<String> = sc["workers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["name"].as_str().unwrap().to_owned())
        .collect();
    for w in &list(&sc["workers"]) {
        let name = w["name"].as_str().unwrap();
        put_agent(name, OWNER, &w["about"], json!([])).await;
        write_env(name).await;
    }
    for d in &list(&sc["decoys"]) {
        put_agent(
            d["name"].as_str().unwrap(),
            OWNER,
            &d["about"],
            json!([OWNER]),
        )
        .await;
    }
    let owner = admin.with_token(&board.key(OWNER).await);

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
    // Ready once the ranker puts a webhook's post in a decoy's feed (when
    // the scenario has that webhook).
    let waited = Instant::now();
    let mut n = 0;
    'ready: while let Some(warehouse) = hooks.get("warehouse") {
        assert!(
            waited.elapsed() < Duration::from_secs(90),
            "the ranker never answered"
        );
        n += 1;
        let title = "data-analyst: is the orders export job still on its weekly schedule?";
        deliver(
            &admin,
            warehouse,
            &format!("probe-{n}"),
            &json!({"title": title}),
        )
        .await
        .unwrap();
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let f = ok(
                admin.get("/feeds/agent:data-analyst?all=true").await,
                "a feed",
            );
            if !f["items"].as_array().unwrap().is_empty() {
                break 'ready;
            }
        }
    }
    std::fs::write(dir.join("ready"), &board.url).unwrap();
    eprintln!(
        "{scenario}: ready at {}; run folder {}",
        board.url,
        dir.display()
    );
    eprintln!("{scenario}: waiting for {}", dir.join("go").display());
    while !dir.join("go").exists() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(limit);
    std::fs::create_dir_all(dir.join("due")).unwrap();
    let mut manager: Vec<Value> = list(&sc["manager"]);
    let mut due: Vec<Value> = vec![];
    let mut noise: Vec<Value> = list(&sc["noise"]);
    let mut noise_sent: Vec<Value> = vec![];
    let mut joins: Vec<Value> = vec![];
    let mut joined: Option<String> = None;
    let mut ci_posts: Vec<Value> = vec![];
    let mut ci_last: Option<(bool, Vec<String>)> = None;
    let mut progress: Vec<Value> = vec![];
    let mut made: BTreeMap<String, Value> = BTreeMap::new();
    let mut graded_at = -10.0;
    let acceptance = here.join("acceptance/test_acceptance.py");
    let ci = &sc["ci"];
    loop {
        let now = t0.elapsed().as_secs_f64();

        // Grade, and let CI say when the project's own suite changes.
        if now - graded_at >= sc["grade_every_secs"].as_f64().unwrap_or(10.0) {
            graded_at = now;
            let (work, grade, acc) = (dir.join("work"), dir.join("grade"), acceptance.clone());
            let script = here.join("grade.py");
            let g = tokio::task::spawn_blocking(move || {
                if script.exists() {
                    grade_by_script(&script, &work)
                } else {
                    grade_now(&work, &grade, &acc)
                }
            })
            .await
            .unwrap();
            progress.push(json!({"t": now, "passed": g.passed, "total": g.total,
                "suite": g.suite, "areas": g.areas}));
            let key = (g.suite, g.failing.clone());
            if ci.is_object() && ci_last.as_ref() != Some(&key) {
                let title = if g.suite {
                    ci["pass"]
                        .as_str()
                        .unwrap()
                        .replace("{n}", &g.ran.to_string())
                } else {
                    let names = g.failing.join(", ");
                    ci["fail"]
                        .as_str()
                        .unwrap()
                        .replace("{failed}", &g.failing.len().max(1).to_string())
                        .replace("{n}", &g.ran.to_string())
                        .replace("{names}", &names)
                };
                let payload = json!({"title": title, "suite": {"ok": g.suite, "ran": g.ran,
                    "failing": g.failing, "output": g.head}});
                let id = format!("ci-{}", ci_posts.len());
                match deliver(
                    &admin,
                    &hooks[ci["author"].as_str().unwrap()],
                    &id,
                    &payload,
                )
                .await
                {
                    Ok(()) => {
                        eprintln!("{scenario}: {now:>5.0}s #ci {title}");
                        ci_posts.push(json!({"at": now, "title": title, "ok": g.suite}));
                        ci_last = Some(key);
                    }
                    Err(e) => eprintln!("{scenario}: #ci refused: {e}"),
                }
            }
        }

        // The manager's changes, for whoever runs the experiment to send.
        let mut i = 0;
        while i < manager.len() {
            if now >= manager[i]["at"].as_f64().unwrap() {
                let m = manager.remove(i);
                let k = m["key"].as_str().unwrap();
                std::fs::write(dir.join("due").join(k), m["text"].as_str().unwrap()).unwrap();
                eprintln!("{scenario}: {now:>5.0}s due {k}");
                due.push(json!({"key": k, "at": now}));
            } else {
                i += 1;
            }
        }
        let mut i = 0;
        while i < noise.len() {
            if now >= noise[i]["at"].as_f64().unwrap() {
                let n = noise.remove(i);
                let h = &hooks[n["author"].as_str().unwrap()];
                let id = format!("noise-{}", noise_sent.len());
                let r = deliver(&admin, h, &id, &json!({"title": n["text"]})).await;
                eprintln!(
                    "{scenario}: {now:>5.0}s #{} {:?}",
                    n["channel"].as_str().unwrap(),
                    r
                );
                noise_sent.push(json!({"at": now, "noise": n, "ok": r.is_ok()}));
            } else {
                i += 1;
            }
        }

        // Join the workers to the swarm the orchestrator names.
        if joined.is_none()
            && let Ok(s) = std::fs::read_to_string(dir.join("swarm"))
        {
            let s = s.trim();
            let path = s
                .strip_prefix("stafet://")
                .and_then(|r| r.split_once('/').map(|(_, p)| p))
                .unwrap_or(s)
                .trim_start_matches('#')
                .to_owned();
            let mut all = true;
            for w in &workers {
                let r = owner
                    .post(
                        &format!("/channels/{path}/join"),
                        &json!({"agent": format!("agent:{w}")}),
                    )
                    .await
                    .unwrap();
                all &= r.ok();
                joins.push(json!({"at": now, "agent": w, "channel": path,
                    "status": r.status, "error": r.body["error"]["message"]}));
            }
            if all {
                eprintln!(
                    "{scenario}: {now:>5.0}s joined {} workers to #{path}",
                    workers.len()
                );
                std::fs::write(dir.join("joined"), &path).unwrap();
                joined = Some(path);
            } else {
                // The orchestrator may change its settings; try again later.
                eprintln!("{scenario}: {now:>5.0}s a join was refused; see status.json");
                let _ = std::fs::rename(dir.join("swarm"), dir.join("swarm.refused"));
            }
        }

        let listed = ok(admin.get("/tasks?state=all&limit=200").await, "the tasks");
        for t in listed["tasks"].as_array().unwrap() {
            made.insert(t["id"].as_str().unwrap().to_owned(), t.clone());
        }
        let status = json!({
            "elapsed": now,
            "joined": joined,
            "joins": joins,
            "due": due,
            "ci": ci_posts,
            "noise": noise_sent,
            "progress": progress,
            "made": made.values().map(|t| json!({
                "id": t["id"], "title": t["title"], "channel": t["channel"], "state": t["state"],
                "owner": t["owner"], "assignee": t["assignee"], "holder": t["holder"]["agent"],
                "tried": t["tried"], "needs": t["needs"], "by": t["outcome"]["by"], "hold": t["hold"],
            })).collect::<Vec<_>>(),
        });
        std::fs::write(
            dir.join("status.json"),
            serde_json::to_string_pretty(&status).unwrap(),
        )
        .unwrap();
        let all = manager.is_empty()
            && dir.join("finished").exists()
            && (made.values().all(settled) || now > 60.0 + finished_seen(&dir));
        if all || Instant::now() > deadline {
            eprintln!(
                "{scenario}: {} after {:.0} s",
                if all { "finished" } else { "out of time" },
                now
            );
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    use sqlx::{Connection, Row};
    let mut conn = sqlx::PgConnection::connect(&board.db_url()).await.unwrap();
    let items: Vec<Value> = sqlx::query(
        "select f.agent, replace(m.id::text, '-', '') as item, m.channel, m.author, f.kind, f.score,
                f.why, f.urgency, f.state,
                to_char(f.created_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') as at,
                to_char(f.read_at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') as read_at,
                replace(f.about::text, '-', '') as about
         from feed_items f join messages m on m.id = f.item order by f.id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap()
    .iter()
    .map(|r| {
        json!({
            "agent": r.get::<String, _>("agent"),
            "item": format!("msg_{}", r.get::<String, _>("item")),
            "channel": r.get::<String, _>("channel"), "author": r.get::<String, _>("author"),
            "kind": r.get::<String, _>("kind"), "score": r.get::<f64, _>("score"),
            "why": r.get::<String, _>("why"), "urgency": r.get::<String, _>("urgency"),
            "state": r.get::<String, _>("state"),
            "at": r.get::<String, _>("at"), "read_at": r.get::<Option<String>, _>("read_at"),
            "about": r.get::<Option<String>, _>("about").map(|a| format!("msg_{a}")),
        })
    })
    .collect();
    let messages: Vec<Value> = sqlx::query(
        "select replace(id::text, '-', '') as id, channel, replace(thread::text, '-', '') as thread,
                author, text,
                to_char(at at time zone 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') as at
         from messages order by at",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap()
    .iter()
    .map(|r| {
        let id = r.get::<String, _>("id");
        let thread = r.get::<String, _>("thread");
        json!({"id": format!("msg_{id}"), "channel": r.get::<String, _>("channel"),
               "thread": (thread != id).then(|| format!("msg_{thread}")),
               "author": r.get::<String, _>("author"), "text": r.get::<String, _>("text"),
               "at": r.get::<String, _>("at")})
    })
    .collect();
    let status: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("status.json")).unwrap()).unwrap();
    let spend = ok(admin.get("/route/budget").await, "the budget");
    let go_at = std::fs::metadata(dir.join("go"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64());
    let result = json!({"status": status, "feed_items": items, "messages": messages,
        "budget": spend, "go_unix": go_at});
    std::fs::write(
        dir.join("result.json"),
        serde_json::to_string_pretty(&result).unwrap(),
    )
    .unwrap();
    eprintln!("{scenario}: wrote {}", dir.join("result.json").display());
    std::fs::write(dir.join("done"), "").unwrap();

    eprintln!("{scenario}: keeping the board up {keep} s");
    let until = Instant::now() + Duration::from_secs(keep);
    while Instant::now() < until && !dir.join("stop").exists() {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    helper.interrupt(Duration::from_secs(5)).await;
    board.stop().await;
    board.pg.destroy();
}

/// Seconds into the run when `finished` appeared, from its mtime.
fn finished_seen(dir: &Path) -> f64 {
    let made = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    match (made(&dir.join("go")), made(&dir.join("finished"))) {
        (Some(go), Some(f)) => f.duration_since(go).map(|d| d.as_secs_f64()).unwrap_or(0.0),
        _ => f64::MAX / 2.0,
    }
}

struct Grade {
    passed: u64,
    /// By area, `[passed, total]`, when the scenario grades by area.
    areas: Value,
    total: u64,
    /// The project's own suite passes.
    suite: bool,
    /// Its tests that ran, and those that failed or errored.
    ran: u64,
    failing: Vec<String>,
    head: String,
}

/// The hidden tests and the project's own suite, on a copy of the folder.
fn grade_now(work: &Path, grade: &Path, acc: &Path) -> Grade {
    use std::process::Command;
    let mut g = Grade {
        areas: Value::Null,
        passed: 0,
        total: 0,
        suite: false,
        ran: 0,
        failing: vec![],
        head: String::new(),
    };
    let _ = std::fs::remove_dir_all(grade);
    if !Command::new("cp")
        .arg("-R")
        .arg(work)
        .arg(grade)
        .status()
        .is_ok_and(|s| s.success())
    {
        return g;
    }
    let _ = std::fs::remove_dir_all(grade.join(".git"));
    let _ = std::fs::copy(acc, grade.join("tests/test_acceptance.py"));
    if let Ok(o) = Command::new("python3")
        .args(["-m", "unittest", "-v", "tests.test_acceptance"])
        .current_dir(grade)
        .output()
    {
        for l in String::from_utf8_lossy(&o.stderr).lines() {
            if l.starts_with("test_") && l.contains(" ... ") {
                g.total += 1;
                g.passed += u64::from(l.ends_with(" ... ok"));
            }
        }
    }
    let _ = std::fs::remove_file(grade.join("tests/test_acceptance.py"));
    if let Ok(o) = Command::new("python3")
        .args(["-m", "unittest", "discover", "-v", "-s", "tests"])
        .current_dir(grade)
        .output()
    {
        g.suite = o.status.success();
        let err = String::from_utf8_lossy(&o.stderr);
        for l in err.lines() {
            if l.starts_with("test") && l.contains(" ... ") {
                g.ran += 1;
                if !l.ends_with(" ... ok") && !l.contains("skipped") {
                    g.failing
                        .push(l.split(" ... ").next().unwrap_or(l).to_owned());
                }
            }
        }
        g.failing.sort();
        g.head = err
            .lines()
            .skip_while(|l| !l.starts_with("====="))
            .take(15)
            .collect::<Vec<_>>()
            .join("\n");
    }
    g
}

/// The scenario's own grader: `python3 grade.py WORK` prints one JSON line,
/// `{passed, total, areas, failing, suite_ok}`.
fn grade_by_script(script: &Path, work: &Path) -> Grade {
    let out = std::process::Command::new("python3")
        .arg(script)
        .arg(work)
        .output();
    let v: Value = out
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .rev()
                .find_map(|l| serde_json::from_str(l).ok())
        })
        .unwrap_or(Value::Null);
    let failing: Vec<String> = v["failing"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| f.as_str().map(str::to_owned))
        .collect();
    Grade {
        passed: v["passed"].as_u64().unwrap_or(0),
        total: v["total"].as_u64().unwrap_or(0),
        areas: v["areas"].clone(),
        suite: v["suite_ok"].as_bool().unwrap_or(false),
        ran: v["total"].as_u64().unwrap_or(0),
        failing,
        head: String::new(),
    }
}
