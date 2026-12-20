//! E9: routing and the For You feed, live, for a person to watch, then
//! checked. See `e9/README.md`.
//!
//! `e9_live [--scorer gemini|rules] [--tasks N] [--spread SECS] [--work SECS]
//! [--seed N] [--wave S] [--return S] [--keep SECS] [--dataset DIR]
//! [--key-file F]`.
//!
//! A real Postgres, `stafet serve` and `stafet helper` as processes, 40
//! agents from the handoff dataset that claim, work for `--work` seconds
//! on what they accept and pass the rest, and people who post: the tasks,
//! and `e9/posts.json` (announcements, posts about a task in flight,
//! replies in its thread, mentions, noise), each labeled with who should
//! get it. A post about a task waits until an owner holds the task.
//!
//! The board's URL and an admin token are written to the run folder
//! (`url`, `admin.token`) for the web view's Routing page. At the end
//! every agent's feed is read and checked against the labels and the
//! board's rules; the result is `result.json`.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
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
};

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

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

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::main]
async fn main() {
    let scorer = arg("scorer").unwrap_or_else(|| "gemini".into());
    let n_tasks: usize = arg_or("tasks", 30);
    let spread: f64 = arg_or("spread", 180.0);
    let work: f64 = arg_or("work", 60.0);
    let seed: u64 = arg_or("seed", 1);
    let wave: u64 = arg_or("wave", 10);
    let ret: u64 = arg_or("return", 20);
    let keep: u64 = arg_or("keep", 0);
    let data = arg("dataset")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("codespace/board/prototypes/handoff"));
    let key_file = arg("key-file")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config/stafet/gemini.key"));
    let posts_file = arg("posts")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("e9/posts.json"));
    let label = format!("{scorer}-seed{seed}");
    let dir = run_dir(&format!("e9-{label}"));

    let directory = read(&data.join("dataset/directory.json"));
    let all_tasks = read(&data.join("dataset/tasks.json"));
    let truth = read(&data.join("_truth/truth.json"));
    let accept = read(&data.join("decisions/accept.json"));
    let posts: Vec<Value> = read(&posts_file).as_array().unwrap().clone();
    let agents: Vec<Value> = directory["agents"].as_array().unwrap().clone();

    // The tasks: every one a post is about, then others to `--tasks`.
    let mut rng = fastrand::Rng::with_seed(seed);
    let about: BTreeSet<String> = posts
        .iter()
        .filter_map(|p| p["about_task"].as_str().map(str::to_owned))
        .collect();
    let mut tasks: Vec<Value> = all_tasks
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| about.contains(t["id"].as_str().unwrap()))
        .cloned()
        .collect();
    let mut rest: Vec<Value> = all_tasks
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| !about.contains(t["id"].as_str().unwrap()))
        .cloned()
        .collect();
    rng.shuffle(&mut rest);
    tasks.extend(rest.into_iter().take(n_tasks.saturating_sub(tasks.len())));
    rng.shuffle(&mut tasks);

    let env = [
        ("STAFET_ROUTE_WAVE_SECS", wave.to_string()),
        ("STAFET_ROUTE_RETURN_SECS", ret.to_string()),
    ];
    let mut board = Board::start(
        &dir,
        Options {
            copies: 1,
            env: &env,
            max_connections: 100,
            through_relay: false,
        },
    )
    .await;
    let admin = board.admin.clone();
    std::fs::write(dir.join("url"), &board.url).unwrap();
    std::fs::write(dir.join("admin.token"), admin.token()).unwrap();

    // The scorer's limits, as an admin sets them on a board.
    ok(
        admin
            .put(
                "/route/budget/settings",
                &json!({"tokens_per_minute": 45_000, "requests_per_second": 200, "tokens_per_day": 1_000_000}),
            )
            .await,
        "the scorer's budget",
    );

    // Public channels: everyone reads and posts in every top channel, but
    // `hr`, which only people read: a post there must reach no agent.
    let mut tops: BTreeSet<String> = tasks
        .iter()
        .map(|t| channel(t["channel"].as_str().unwrap()))
        .chain(
            posts
                .iter()
                .map(|p| channel(p["channel"].as_str().unwrap())),
        )
        .map(|c| c.split('/').next().unwrap().to_owned())
        .collect();
    tops.remove("hr");
    let mut people: BTreeSet<String> = posts
        .iter()
        .map(|p| p["author"].as_str().unwrap().to_owned())
        .collect();
    people.insert("user:poster".into());
    for c in &tops {
        ok(
            admin
                .put("/grants", &json!({"principal": "everyone", "verb": "read", "resource": format!("channel:{c}")}))
                .await,
            "a grant",
        );
    }
    for c in tops.iter().cloned().chain(["hr".to_owned()]) {
        for p in &people {
            ok(
                admin
                    .put("/grants", &json!({"principal": p, "verb": "post", "resource": format!("channel:{c}")}))
                    .await,
                "a grant",
            );
            if c == "hr" {
                ok(
                    admin
                        .put(
                            "/grants",
                            &json!({"principal": p, "verb": "read", "resource": "channel:hr"}),
                        )
                        .await,
                    "a grant",
                );
            }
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
    let mut speakers: HashMap<String, stafet_experiments::api::Api> = HashMap::new();
    for p in &people {
        speakers.insert(p.clone(), admin.with_token(&board.key(p).await));
    }
    let poster = speakers["user:poster"].clone();

    let ranker_token = board.key("agent:ranker").await;
    std::fs::write(dir.join("ranker.token"), &ranker_token).unwrap();
    let scorer_yaml = match scorer.as_str() {
        "gemini" => format!("{{ gemini: {{ key_file: {} }} }}", key_file.display()),
        _ => "rules".into(),
    };
    let ranker_log = dir.join("ranker.jsonl");
    std::fs::write(
        dir.join("helper.yaml"),
        format!(
            "url: {url}\nranker:\n  credential: {{ file: {d}/ranker.token }}\n  scorer: {scorer_yaml}\n  concurrent: 8\n  log: {log}\n",
            url = board.url,
            d = dir.display(),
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
    // The ranker follows from the log's end: wait until it answers a post.
    let waited = Instant::now();
    'ready: loop {
        assert!(
            waited.elapsed() < Duration::from_secs(90),
            "the ranker never answered"
        );
        let probe = ok(
            poster
                .post(
                    &format!("/channels/{}/messages", tops.iter().next().unwrap()),
                    &json!({"text": "probe @web-fixer"}),
                )
                .await,
            "a probe",
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let f = ok(admin.get("/feeds/agent:web-fixer?all=true").await, "a feed");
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
    eprintln!(
        "e9: the ranker answered in {:.1} s",
        waited.elapsed().as_secs_f64()
    );
    eprintln!(
        "e9: open {}/#/routing as the admin in {}/admin.token",
        board.url,
        dir.display()
    );

    // The agents: claim, work `--work` seconds on what the recorded
    // decision accepts, pass the rest.
    let held: Arc<Mutex<HashMap<String, String>>> = Arc::default(); // task id -> agent
    let ds_of: Arc<Mutex<HashMap<String, String>>> = Arc::default();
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
        let (held, ds_of, stop) = (held.clone(), ds_of.clone(), stop.clone());
        handles.push(tokio::spawn(async move {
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
                let attempt = api.with_token(r.body["token"].as_str().unwrap());
                tokio::time::sleep(Duration::from_millis(800)).await;
                let ds = ds_of.lock().unwrap().get(&id).cloned().unwrap_or_default();
                if !table.get(&ds).copied().unwrap_or(false) {
                    let _ = attempt
                        .post(&format!("/tasks/{id}/pass"), &json!({"reason": "not mine"}))
                        .await;
                    continue;
                }
                held.lock().unwrap().insert(id.clone(), name.clone());
                let _ = attempt
                    .post(
                        &format!(
                            "/channels/{}/messages",
                            r.body["task"]["channel"].as_str().unwrap()
                        ),
                        &json!({"text": "on it", "thread": id}),
                    )
                    .await;
                let until = Instant::now() + Duration::from_secs_f64(work);
                while Instant::now() < until && !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                let _ = attempt
                    .post(&format!("/tasks/{id}/complete"), &json!({"text": "done"}))
                    .await;
                held.lock().unwrap().remove(&id);
            }
        }));
    }

    // People: tasks uniform over the spread; posts not about a task over
    // the same span; a post about a task once an owner holds it.
    let mut times: Vec<f64> = tasks.iter().map(|_| rng.f64() * spread).collect();
    times.sort_by(f64::total_cmp);
    let t0 = Instant::now();
    let mut plan: Vec<(f64, usize, bool)> = times
        .iter()
        .enumerate()
        .map(|(i, t)| (*t, i, true))
        .collect();
    for (i, p) in posts.iter().enumerate() {
        if p["about_task"].is_null() {
            plan.push((15.0 + rng.f64() * spread, i, false));
        }
    }
    plan.sort_by(|a, b| a.0.total_cmp(&b.0));
    let by_ds: Arc<Mutex<HashMap<String, String>>> = Arc::default(); // dataset id -> task id
    let posted: Arc<Mutex<Vec<Value>>> = Arc::default();

    // Posts about a task wait for an owner to hold it, up to 120 s.
    let mut waiting = vec![];
    for p in posts.iter().filter(|p| !p["about_task"].is_null()).cloned() {
        let (by_ds, held, posted, speakers) = (
            by_ds.clone(),
            held.clone(),
            posted.clone(),
            speakers.clone(),
        );
        let owners = strs(&truth[p["about_task"].as_str().unwrap()]["owners"]);
        let task_ch = all_tasks
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == p["about_task"])
            .map(|t| channel(t["channel"].as_str().unwrap()));
        waiting.push(tokio::spawn(async move {
            let ds = p["about_task"].as_str().unwrap().to_owned();
            let began = Instant::now();
            let (task, holder) = loop {
                let task = by_ds.lock().unwrap().get(&ds).cloned();
                if let Some(task) = &task {
                    let h = held.lock().unwrap().get(task).cloned();
                    if let Some(h) = h.filter(|h| owners.contains(h)) {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        break (Some(task.clone()), Some(h));
                    }
                }
                if began.elapsed() > Duration::from_secs(spread as u64 + 120) {
                    break (task, None);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            };
            let who = &speakers[p["author"].as_str().unwrap()];
            let ch = channel(p["channel"].as_str().unwrap());
            let mut body = json!({"text": p["text"]});
            if p["kind"] == "reply"
                && let Some(t) = &task
            {
                body["thread"] = json!(t);
            }
            // A reply goes in the task's own channel.
            let ch = match (&task, p["kind"] == "reply") {
                (Some(_), true) => task_ch.unwrap_or(ch),
                _ => ch,
            };
            let r = who.post(&format!("/channels/{ch}/messages"), &body).await;
            let id = r
                .ok()
                .filter(|r| r.ok())
                .and_then(|r| r.body["id"].as_str().map(str::to_owned));
            posted.lock().unwrap().push(json!({
                "post": p, "id": id, "task": task, "holder": holder,
                "at": began.elapsed().as_secs_f64(),
            }));
        }));
    }

    let hr_post = json!({"id": "HR1", "kind": "private", "channel": "hr", "author": "user:poster",
        "text": "@web-fixer @secrets-rotator salary review letters go out Friday; agents cannot read this channel.",
        "expect": [], "maybe": [], "about_task": null});
    for (at, i, is_task) in plan {
        tokio::time::sleep(Duration::from_secs_f64(at).saturating_sub(t0.elapsed())).await;
        if is_task {
            let t = &tasks[i];
            let ds = t["id"].as_str().unwrap().to_owned();
            let r = ok(
                poster
                    .post("/tasks", &json!({"channel": channel(t["channel"].as_str().unwrap()), "text": t["text"], "labels": t["labels"]}))
                    .await,
                "a task",
            );
            let id = r["id"].as_str().unwrap().to_owned();
            ds_of.lock().unwrap().insert(id.clone(), ds.clone());
            by_ds.lock().unwrap().insert(ds, id);
        } else {
            let p = &posts[i];
            let who = &speakers[p["author"].as_str().unwrap()];
            let r = who
                .post(
                    &format!(
                        "/channels/{}/messages",
                        channel(p["channel"].as_str().unwrap())
                    ),
                    &json!({"text": p["text"]}),
                )
                .await;
            let id = r
                .ok()
                .filter(|r| r.ok())
                .and_then(|r| r.body["id"].as_str().map(str::to_owned));
            posted
                .lock()
                .unwrap()
                .push(json!({"post": p, "id": id, "at": t0.elapsed().as_secs_f64()}));
        }
    }
    let r = poster
        .post("/channels/hr/messages", &json!({"text": hr_post["text"]}))
        .await;
    let id = r
        .ok()
        .filter(|r| r.ok())
        .and_then(|r| r.body["id"].as_str().map(str::to_owned));
    posted
        .lock()
        .unwrap()
        .push(json!({"post": hr_post, "id": id, "at": t0.elapsed().as_secs_f64()}));
    for w in waiting {
        let _ = w.await;
    }
    eprintln!(
        "e9: everything posted after {:.0} s; settling",
        t0.elapsed().as_secs_f64()
    );
    tokio::time::sleep(Duration::from_secs(20)).await;

    let posted: Vec<Value> = posted.lock().unwrap().clone();
    let result = check(&board.db_url(), &posted, &ranker_log).await;
    std::fs::write(
        dir.join("result.json"),
        serde_json::to_string_pretty(&result).unwrap(),
    )
    .unwrap();
    println!(
        "{}",
        serde_json::to_string_pretty(&result["summary"]).unwrap()
    );
    eprintln!("e9: wrote {}", dir.join("result.json").display());

    if keep > 0 {
        eprintln!("e9: keeping the board up {keep} s more");
        tokio::time::sleep(Duration::from_secs(keep)).await;
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for h in handles {
        let _ = tokio::time::timeout(Duration::from_secs(10), h).await;
    }
    helper.interrupt(Duration::from_secs(5)).await;
    board.stop().await;
    board.pg.destroy();
}

/// Every agent's feed against the labels and the board's rules.
async fn check(db_url: &str, posted: &[Value], ranker_log: &std::path::Path) -> Value {
    // Who got each post: every item the board kept, read from its table,
    // since a feed answers its top 50.
    use sqlx::{Connection, Row};
    let mut conn = sqlx::PgConnection::connect(db_url).await.unwrap();
    let rows = sqlx::query(
        "select f.agent, m.id::text as item, f.kind, f.score, f.why, f.state, f.urgency
         from feed_items f join messages m on m.id = f.item order by f.id",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let mut got: HashMap<String, Vec<(String, String, f64, String)>> = HashMap::new();
    let mut dropped = 0;
    for r in &rows {
        if r.get::<String, _>("state") == "dropped" {
            dropped += 1;
            continue;
        }
        let agent: String = r.get("agent");
        // A message id is `msg_` and its uuid's hex.
        let item = format!("msg_{}", r.get::<String, _>("item").replace('-', ""));
        got.entry(item).or_default().push((
            agent.trim_start_matches("agent:").to_owned(),
            r.get("kind"),
            r.get("score"),
            r.get("why"),
        ));
    }
    let dupes: i64 = sqlx::query_scalar(
        "select count(*) from (select agent, item, rev, kind, note from feed_items
         group by 1, 2, 3, 4, 5 having count(*) > 1) d",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    let over_cap: Vec<String> = sqlx::query_scalar(
        "select agent from feed_items where state = 'unread' and urgency = 'routine'
         group by agent having count(*) > 20",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    let unreadable: i64 = sqlx::query_scalar(
        "select count(*) from feed_items f join messages m on m.id = f.item
         where m.channel = 'hr' or m.channel like 'hr/%'",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    let log: Vec<Value> = std::fs::read_to_string(ranker_log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let mut rows = vec![];
    let mut by_kind: BTreeMap<String, [u32; 4]> = BTreeMap::new(); // tp, fp, fn, maybe-hits
    for p in posted {
        let post = &p["post"];
        let kind = post["kind"].as_str().unwrap().to_owned();
        let Some(id) = p["id"].as_str() else {
            rows.push(json!({"post": post["id"], "kind": kind, "error": "not posted"}));
            continue;
        };
        let expect: BTreeSet<String> = strs(&post["expect"]).into_iter().collect();
        let maybe: BTreeSet<String> = strs(&post["maybe"]).into_iter().collect();
        let recipients = got.get(id).cloned().unwrap_or_default();
        let to: BTreeSet<String> = recipients.iter().map(|r| r.0.clone()).collect();
        let tp = to.intersection(&expect).count() as u32;
        let fp: Vec<&String> = to
            .iter()
            .filter(|a| !expect.contains(*a) && !maybe.contains(*a))
            .collect();
        let miss: Vec<&String> = expect.iter().filter(|a| !to.contains(*a)).collect();
        let mh = to.iter().filter(|a| maybe.contains(*a)).count() as u32;
        let k = by_kind.entry(kind.clone()).or_default();
        k[0] += tp;
        k[1] += fp.len() as u32;
        k[2] += miss.len() as u32;
        k[3] += mh;
        let scored = log.iter().find(|l| l["kind"] == "post" && l["id"] == id);
        rows.push(json!({
            "post": post["id"], "kind": kind, "text": post["text"],
            "expect": expect, "got": recipients.iter().map(|r| json!({"agent": r.0, "kind": r.1, "score": r.2, "why": r.3})).collect::<Vec<_>>(),
            "false_positives": fp, "missed": miss,
            "held_by": p["holder"], "ranked": scored.map(|s| s["why"].clone()),
        }));
    }
    let sum = |i: usize| by_kind.values().map(|k| k[i]).sum::<u32>();
    let (tp, fp, fnn) = (sum(0), sum(1), sum(2));
    let pr = |a: u32, b: u32| {
        if a + b == 0 {
            1.0
        } else {
            a as f64 / (a + b) as f64
        }
    };
    let post_tokens: f64 = log
        .iter()
        .filter(|l| l["kind"] == "post" || l["kind"] == "catchup")
        .filter_map(|l| l["tokens"].as_f64())
        .sum();
    json!({
        "summary": {
            "posts": posted.len(),
            "precision": pr(tp, fp),
            "recall": pr(tp, fnn),
            "by_kind": by_kind.iter().map(|(k, v)| (k.clone(), json!({"hits": v[0], "false_positives": v[1], "missed": v[2], "maybe_hits": v[3]}))).collect::<BTreeMap<_, _>>(),
            "rules": {
                "duplicate_items": dupes,
                "agents_over_20_unread": over_cap,
                "items_in_a_channel_no_agent_reads": unreadable,
                "dropped_by_the_cap": dropped,
            },
            "post_and_catchup_tokens": post_tokens,
        },
        "posts": rows,
    })
}
