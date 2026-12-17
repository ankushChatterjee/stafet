//! E2: the guarantees under faults. Two servers, two runners and two
//! helpers on a Postgres of their own, scripted agents writing a ledger,
//! and processes killed, frozen and cut off at random. The invariants are
//! checked from the database and the ledger. See docs/16_testing.md,
//! "Faults".
//!
//! `e2_faults --seed N [--tasks 300] [--keep]`; `STAFET_BIN` picks the
//! binary (a scratch build for the controls).

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{Request, Response, service::service_fn};
use hyper_util::rt::TokioIo;
use nix::sys::signal::Signal;
use reqwest::Method;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, Row};
use stafet_experiments::{
    api::Api,
    arg, arg_or,
    board::{Board, Options},
    proc::{Proc, Spec, stafet, with_marker},
    run_dir,
};
use tokio::net::TcpListener;

const AGENTS: usize = 24;
const CHANNELS: usize = 4;
const LEASE: u64 = 6;

const AGENT_SH: &str = r#"#!/bin/bash
# E2's scripted agent. $1 is the run's marker, so leftovers can be found.
L="$E2_LEDGER"; t="$STAFET_TASK"
brief="$(cat)"
mode="$(printf '%s' "$brief" | grep -o 'mode=[a-z0-9]*' | head -1 | cut -d= -f2)"
info="$(stafet --json task show "$t" 2>/dev/null)" || { echo "noshow $t - $$" >>"$L"; exit 75; }
flat="$(printf '%s' "$info" | tr -d ' \n')"
epoch="$(printf '%s' "$flat" | grep -o '"epoch":[0-9]*' | head -1 | cut -d: -f2)"
attempts="$(printf '%s' "$flat" | grep -o '"attempts":[0-9]*' | head -1 | cut -d: -f2)"
log() { echo "$1 $t $epoch $$ $2" >>"$L"; }
log start "$STAFET_AGENT"
reply() { if stafet reply "$t" "e2 epoch=$epoch pid=$$" >/dev/null 2>&1; then log reply ok; else log reply no; fi; }
done_self() { if stafet task done "$t" "done by agent epoch=$epoch" >/dev/null 2>&1; then log done ok; else log done no; fi; }
sleep "0.$((RANDOM % 10))"
case "$mode" in
  fail1) if [ "$attempts" = 1 ]; then reply; echo "epoch=$epoch failing once" >&2; log exit 1; exit 1; fi; reply ;;
  failall) reply; echo "epoch=$epoch always fails" >&2; log exit 1; exit 1 ;;
  pass) if stafet task pass "$t" --reason "not mine epoch=$epoch" >/dev/null 2>&1; then log pass ok; else log pass no; fi; exit 0 ;;
  slow) sleep 14; reply; done_self; exit 0 ;;
  self) reply; done_self; exit 0 ;;
  *) reply ;;
esac
echo "epoch=$epoch done"
log exit 0
exit 0
"#;

/// Links a post to a task when their IDs end in the same digit: about one
/// in sixteen, so the feed writes entries without flooding.
const FEED_SH: &str = r#"#!/bin/sh
doc="$(cat)"
ids() { grep -o '"id":"[a-z]*_[0-9a-z]*"' | cut -d'"' -f4; }
posts="$(printf '%s' "$doc" | sed 's/"tasks":.*//' | ids)"
tasks="$(printf '%s' "$doc" | sed 's/.*"tasks"://' | ids)"
sep=""
printf '{"links":['
for p in $posts; do
  for t in $tasks; do
    if [ "${p#"${p%?}"}" = "${t#"${t%?}"}" ]; then
      printf '%s{"post":"%s","task":"%s","reason":"same last digit"}' "$sep" "$p" "$t"
      sep=","
    fi
  done
done
printf ']}\n'
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Ok,
    SelfDone,
    Fail1,
    FailAll,
    Pass,
    Slow,
}

impl Mode {
    fn word(self) -> &'static str {
        match self {
            Mode::Ok => "ok",
            Mode::SelfDone => "self",
            Mode::Fail1 => "fail1",
            Mode::FailAll => "failall",
            Mode::Pass => "pass",
            Mode::Slow => "slow",
        }
    }
}

struct Run {
    seed: u64,
    dir: PathBuf,
    board: Board,
    runners: Vec<Proc>,
    helpers: Vec<Proc>,
    marker: String,
    ledger: PathBuf,
    faults: BTreeMap<&'static str, u32>,
}

#[tokio::main]
async fn main() {
    let seed: u64 = arg_or("seed", 1);
    let n_tasks: usize = arg_or("tasks", 300);
    let keep = std::env::args().any(|a| a == "--keep");
    let label = arg("label").unwrap_or_else(|| "e2".into());
    let dir = run_dir(&format!("{label}-{seed}"));
    eprintln!("e2  seed {seed}  folder {}", dir.display());
    let started = Instant::now();

    let env = [("STAFET_LEASE_SECS", LEASE.to_string())];
    let board = Board::start(
        &dir,
        Options {
            copies: 2,
            env: &env,
            max_connections: 300,
            through_relay: true,
        },
    )
    .await;
    let receiver = Receiver::start(seed).await;
    let marker = format!("E2AGENT-{seed}-{}", std::process::id());
    let ledger = dir.join("ledger");
    std::fs::write(&ledger, "").unwrap();
    let mut run = Run {
        seed,
        dir: dir.clone(),
        board,
        runners: vec![],
        helpers: vec![],
        marker,
        ledger,
        faults: BTreeMap::new(),
    };
    let hook = setup(&mut run, &receiver).await;
    for r in &mut run.runners {
        r.start();
    }
    for h in &mut run.helpers {
        h.start();
    }

    // The workload and the faults run together; faults go on for 60 s
    // after the last post.
    let api = run.board.admin.clone();
    let work = tokio::spawn(workload(api.clone(), seed, n_tasks, hook));
    let mut rng = fastrand::Rng::with_seed(seed);
    let mut chaos_until: Option<Instant> = None;
    let mut pg_restarts = 0;
    let began = Instant::now();
    let tasks = loop {
        if work.is_finished() && chaos_until.is_none() {
            chaos_until = Some(Instant::now() + Duration::from_secs(60));
        }
        if chaos_until.is_some_and(|t| Instant::now() > t) {
            break work.await.expect("the workload");
        }
        tokio::time::sleep(Duration::from_millis(rng.u64(2000..6000))).await;
        let elapsed = began.elapsed().as_secs();
        if pg_restarts < 2 && elapsed > 40 + 60 * pg_restarts {
            pg_restarts += 1;
            fault_pg(&mut run).await;
        } else {
            fault(&mut run, &mut rng).await;
        }
        revive(&mut run).await;
    };
    eprintln!(
        "faults stopped after {:?}: {:?}",
        began.elapsed(),
        run.faults
    );

    // Settle: everything that can still move, moves.
    let settled = settle(&run, &tasks.ids).await;
    let delivered_by = Instant::now() + Duration::from_secs(60);
    let mut conn = PgConnection::connect(&run.board.db_url()).await.unwrap();
    while Instant::now() < delivered_by {
        let want = subscribed_events(&mut conn).await;
        let got = receiver.ids();
        if want.iter().all(|w| got.contains(w)) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    for r in &mut run.runners {
        r.interrupt(Duration::from_secs(20)).await;
    }
    for h in &mut run.helpers {
        h.interrupt(Duration::from_secs(10)).await;
    }
    tokio::time::sleep(Duration::from_secs(15)).await;
    let orphans = with_marker(&run.marker);
    for p in &orphans {
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(*p), Signal::SIGKILL);
    }

    let report = check(&mut conn, &run, &tasks, &receiver, orphans.len(), settled).await;
    run.board.stop().await;
    let out = json!({
        "seed": seed, "label": label, "tasks": n_tasks, "seconds": started.elapsed().as_secs(),
        "faults": run.faults, "restarts": {
            "servers": run.board.servers.iter().map(|s| s.starts).collect::<Vec<_>>(),
            "runners": run.runners.iter().map(|s| s.starts).collect::<Vec<_>>(),
            "helpers": run.helpers.iter().map(|s| s.starts).collect::<Vec<_>>(),
        },
        "report": report,
    });
    let file = stafet_experiments::root()
        .join("target/experiments/results")
        .join(format!("{label}-seed{seed}.json"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, serde_json::to_string_pretty(&out).unwrap()).unwrap();
    println!(
        "{}",
        serde_json::to_string_pretty(&out["report"]["verdicts"]).unwrap()
    );
    println!("written  {}", file.display());
    if !keep {
        run.board.pg.destroy();
        let _ = std::fs::remove_dir_all(&run.dir);
    }
}

/// Agents, grants, runners, helpers, a subscription and a hook. Answers
/// the hook's key and secret.
async fn setup(run: &mut Run, rx: &Receiver) -> (String, String) {
    let a = &run.board.admin;
    let dir = &run.dir;
    let agent_sh = dir.join("agent.sh");
    std::fs::write(&agent_sh, AGENT_SH).unwrap();
    let feed_sh = dir.join("feed.sh");
    std::fs::write(&feed_sh, FEED_SH).unwrap();
    for f in [&agent_sh, &feed_sh] {
        chmod_x(f);
    }
    ok(a.put("/teams/e2", &json!({"members": ["user:exp"]})).await);
    ok(
        a.put("/channels/e2/settings", &json!({"person": "user:boss"}))
            .await,
    );
    let mut names = vec![];
    for i in 0..AGENTS {
        let name = format!("agent:e2/a{i:02}");
        let body = json!({
            "owner": "team:e2",
            "card": {"description": format!("scripted agent {i}"), "skills": []},
            "takes_from": ["team:e2", "agent:inbox"],
            "limits": {"concurrent": 2},
            "run": {
                "command": ["bash", agent_sh.display().to_string(), run.marker],
                "runs_on": {"pool": "e2"}
            }
        });
        ok(a.put(&format!("/agents/{name}"), &body).await);
        // So the feed may offer it posts.
        ok(a.put(
            "/grants",
            &json!({"principal": name, "verb": "read", "resource": "channel:e2"}),
        )
        .await);
        names.push(name);
    }
    let grants = [
        ("agent:inbox", "read", "channel:e2"),
        ("agent:feed", "read", "channel:e2"),
        ("agent:feed", "read", "channel:feed"),
        ("agent:feed", "post", "channel:feed"),
        ("agent:sender", "read", "channel:e2"),
    ];
    for (p, v, r) in grants {
        ok(a.put(
            "/grants",
            &json!({"principal": p, "verb": v, "resource": r}),
        )
        .await);
    }
    for p in ["agent:inbox", "agent:feed", "agent:sender"] {
        for v in ["read", "post"] {
            ok(a.put(
                "/grants",
                &json!({"principal": p, "verb": v, "resource": "channel:helper"}),
            )
            .await);
        }
    }
    ok(a.put(
        "/subscriptions/e2out",
        &json!({"url": rx.url, "kinds": ["task.completed", "task.blocked"], "under": "e2"}),
    )
    .await);
    let h = a
        .put(
            "/hooks/e2in",
            &json!({"channel": "e2/hooks", "makes": "post", "scheme": "token"}),
        )
        .await
        .unwrap();
    assert!(h.ok(), "hook: {}", h.body);
    let hook = (
        h.body["key"].as_str().unwrap().to_owned(),
        h.body["secret"].as_str().unwrap().to_owned(),
    );

    // Runners: enrolled by the admin, then given slots, the ledger and timing.
    let path_env = format!(
        "{}:{}",
        stafet_experiments::stafet_bin().parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    for r in ["r1", "r2"] {
        let mut args = vec!["runner", "enroll", r, "--pool", "e2"];
        for n in &names {
            args.extend(["--agent", n.as_str()]);
        }
        stafet(&run.board.home, &[], &args).await.expect("enroll");
        ok(a.put(
            "/grants",
            &json!({"principal": format!("runner:{r}"), "verb": "host", "resource": "pool:e2"}),
        )
        .await);
        let yaml = run.board.home.join("runners").join(r).join("runner.yaml");
        let mut s = std::fs::read_to_string(&yaml).unwrap();
        s = s.replace("slots: 1", "slots: 4");
        s.push_str("env: [E2_LEDGER]\ntiming: { claim_wait: 5, kill_grace: 2, drain: 5 }\n");
        std::fs::write(&yaml, s).unwrap();
        run.runners.push(Proc::new(Spec {
            name: format!("runner-{r}"),
            program: stafet_experiments::stafet_bin(),
            args: vec![
                "runner".into(),
                "start".into(),
                "--config".into(),
                yaml.display().to_string(),
            ],
            env: vec![
                ("STAFET_HOME".into(), run.board.home.display().to_string()),
                ("E2_LEDGER".into(), run.ledger.display().to_string()),
                ("PATH".into(), path_env.clone()),
            ],
            log_dir: dir.join("logs"),
        }));
    }

    // Helpers: two copies of inbox, feed and sender.
    let mut rules = String::from("rules:\n");
    for c in 0..CHANNELS {
        for i in 0..AGENTS {
            rules.push_str(&format!(
                "  - {{ channel: e2/c{c}, labels: {{ route: a{i:02} }}, assign: agent:e2/a{i:02} }}\n"
            ));
        }
    }
    std::fs::write(dir.join("rules.yaml"), rules).unwrap();
    let inbox = run.board.key("agent:inbox").await;
    let feed = run.board.key("agent:feed").await;
    let sender = run.board.key("agent:sender").await;
    for (n, t) in [("inbox", &inbox), ("feed", &feed), ("sender", &sender)] {
        std::fs::write(dir.join(format!("{n}.token")), t).unwrap();
    }
    for i in 0..2 {
        let state = dir.join(format!("helper{i}-state"));
        let yaml = format!(
            "url: {url}\nstate_dir: {state}\nnotices: helper\n\
             inbox:\n  credential: {{ file: {d}/inbox.token }}\n  decider: {{ rules: {d}/rules.yaml }}\n\
             feed:\n  credential: {{ file: {d}/feed.token }}\n  decider:\n    command: [{d}/feed.sh]\n\
             \x20 window_ms: 500\n  backfill: 50\n\
             sender:\n  credential: {{ file: {d}/sender.token }}\n  allow_private: true\n  timeout: 5\n  refresh: 2\n",
            url = run.board.url,
            state = state.display(),
            d = dir.display(),
        );
        let file = dir.join(format!("helper{i}.yaml"));
        std::fs::write(&file, yaml).unwrap();
        run.helpers.push(Proc::new(Spec {
            name: format!("helper{i}"),
            program: stafet_experiments::stafet_bin(),
            args: vec![
                "helper".into(),
                "start".into(),
                "--config".into(),
                file.display().to_string(),
            ],
            env: vec![("STAFET_HOME".into(), run.board.home.display().to_string())],
            log_dir: dir.join("logs"),
        }));
    }
    hook
}

fn chmod_x(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn ok(r: Result<stafet_experiments::api::Answer, String>) {
    let a = r.expect("a setup request");
    assert!(a.ok(), "setup: {} {}", a.status, a.body);
}

struct Posted {
    ids: Vec<String>,
    modes: HashMap<String, Mode>,
    hook_deliveries: Vec<String>,
}

/// 300 tasks of mixed shapes over about 100 s, 30 posts, and 40 hook
/// deliveries sent twice each.
async fn workload(api: Api, seed: u64, n: usize, hook: (String, String)) -> Posted {
    let mut rng = fastrand::Rng::with_seed(seed ^ 0x5eed);
    let mut ids: Vec<(String, usize)> = vec![];
    let mut modes = HashMap::new();
    let mut deliveries = vec![];
    let give_up = Duration::from_secs(120);
    for i in 0..n {
        let ch = i % CHANNELS;
        let channel = format!("e2/c{ch}");
        let r = rng.u32(0..100);
        let (mode, routed) = match r {
            0..35 => (Mode::Ok, false),
            35..45 => (Mode::SelfDone, false),
            45..60 => (Mode::Fail1, false),
            60..67 => (Mode::FailAll, false),
            67..75 => (Mode::Pass, false),
            75..83 => (Mode::Slow, false),
            _ => (
                if r.is_multiple_of(2) {
                    Mode::Ok
                } else {
                    Mode::SelfDone
                },
                true,
            ),
        };
        let agent = rng.usize(0..AGENTS);
        let mut body = json!({
            "channel": channel,
            "title": format!("t{i}"),
            "text": format!("e2 task {i} mode={}", mode.word()),
        });
        if routed {
            body["labels"] = json!({"route": format!("a{agent:02}")});
        } else {
            body["for"] = json!(format!("agent:e2/a{agent:02}"));
        }
        // About one in six needs one or two earlier tasks elsewhere.
        if i >= 10 && rng.u32(0..6) == 0 {
            let others: Vec<&String> = ids
                .iter()
                .filter(|(_, c)| *c != ch)
                .map(|(id, _)| id)
                .collect();
            let k = rng.usize(1..3).min(others.len());
            let needs: BTreeSet<&String> =
                (0..k).map(|_| others[rng.usize(0..others.len())]).collect();
            body["needs"] = json!(needs);
        }
        let key = format!("e2-{seed}-task-{i}");
        match api.must(Method::POST, "/tasks", &body, &key, give_up).await {
            Ok(a) => {
                let id = a.body["id"].as_str().unwrap().to_owned();
                modes.insert(id.clone(), mode);
                ids.push((id, ch));
            }
            Err(e) => eprintln!("task {i} not posted: {e}"),
        }
        if i % 10 == 5 {
            let body = json!({"text": format!("e2 note {i}: the build is red")});
            let key = format!("e2-{seed}-post-{i}");
            let _ = api
                .must(
                    Method::POST,
                    &format!("/channels/e2/c{ch}/messages"),
                    &body,
                    &key,
                    give_up,
                )
                .await;
        }
        if i % 7 == 3 && deliveries.len() < 40 {
            let id = format!("d-{seed}-{i}");
            deliver_twice(&api, &hook, &id, rng.bool()).await;
            deliveries.push(id);
        }
        tokio::time::sleep(Duration::from_millis(rng.u64(150..500))).await;
    }
    Posted {
        ids: ids.into_iter().map(|(i, _)| i).collect(),
        modes,
        hook_deliveries: deliveries,
    }
}

async fn deliver_twice(api: &Api, hook: &(String, String), id: &str, at_once: bool) {
    let send = || async {
        let url = format!("{}/v1/hooks/{}/deliver", api.base, hook.0);
        for _ in 0..200 {
            let r = api
                .http()
                .post(&url)
                .header("x-hook-token", &hook.1)
                .header("webhook-id", id)
                .json(&json!({"title": format!("alert {id}")}))
                .send()
                .await;
            if r.is_ok_and(|r| r.status().is_success()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    };
    if at_once {
        tokio::join!(send(), send());
    } else {
        send().await;
        send().await;
    }
}

async fn fault(run: &mut Run, rng: &mut fastrand::Rng) {
    let what = rng.u32(0..100);
    let name = match what {
        0..25 => {
            let i = rng.usize(0..run.board.servers.len());
            run.board.servers[i].kill9().await;
            tokio::time::sleep(Duration::from_millis(rng.u64(0..3000))).await;
            run.board.servers[i].start();
            "kill server"
        }
        25..45 => {
            let i = rng.usize(0..run.runners.len());
            run.runners[i].kill9().await;
            tokio::time::sleep(Duration::from_millis(rng.u64(0..3000))).await;
            run.runners[i].start();
            "kill runner"
        }
        45..60 => {
            let i = rng.usize(0..run.helpers.len());
            run.helpers[i].kill9().await;
            tokio::time::sleep(Duration::from_millis(rng.u64(0..3000))).await;
            run.helpers[i].start();
            "kill helper"
        }
        60..80 => {
            // Past the lease: the late writer.
            let i = rng.usize(0..run.runners.len());
            run.runners[i].signal(Signal::SIGSTOP);
            tokio::time::sleep(Duration::from_secs(LEASE + 4)).await;
            run.runners[i].signal(Signal::SIGCONT);
            "freeze runner"
        }
        _ => {
            run.board
                .db_relay
                .cut(Duration::from_millis(rng.u64(2000..6000)));
            "cut database"
        }
    };
    *run.faults.entry(name).or_default() += 1;
}

async fn fault_pg(run: &mut Run) {
    let pg_crash = run.board.pg.crash();
    if let Err(e) = pg_crash {
        eprintln!("postgres stop: {e}");
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    if let Err(e) = run.board.pg.up() {
        eprintln!("postgres start: {e}");
    }
    *run.faults.entry("restart postgres").or_default() += 1;
}

/// Starts again any process that died by itself (a server that could not
/// reach the database at start, say).
async fn revive(run: &mut Run) {
    for p in run
        .board
        .servers
        .iter_mut()
        .chain(&mut run.runners)
        .chain(&mut run.helpers)
    {
        if !p.running() {
            p.start();
        }
    }
}

/// Waits up to 150 s until no task can still move by itself. Answers the
/// seconds it took, or None if it gave up.
async fn settle(run: &Run, ids: &[String]) -> Option<u64> {
    let mut conn = PgConnection::connect(&run.board.db_url()).await.unwrap();
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(150) {
        let moving = moving(&mut conn).await;
        if moving == 0 {
            return Some(began.elapsed().as_secs());
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    eprintln!(
        "{} of {} tasks still moving after 150 s",
        moving(&mut conn).await,
        ids.len()
    );
    None
}

/// Tasks ready or claimed, or waiting with every need completed.
async fn moving(conn: &mut PgConnection) -> i64 {
    sqlx::query_scalar(
        "select count(*) from tasks t where (t.state in ('ready', 'claimed')
             and t.assignee not like 'user:%')
           or (t.state = 'waiting' and not exists (
                select 1 from task_needs n join tasks d on d.id = n.need
                where n.task = t.id and d.state <> 'completed'))",
    )
    .fetch_one(conn)
    .await
    .unwrap_or(-1)
}

async fn subscribed_events(conn: &mut PgConnection) -> Vec<String> {
    let start: Option<String> =
        sqlx::query_scalar("select start_cursor from subscriptions where name = 'e2out'")
            .fetch_optional(&mut *conn)
            .await
            .ok()
            .flatten()
            .flatten();
    // Without a recorded start the sender began where the log ended; every
    // event after the subscription's own making is wanted either way.
    let (xid, gid) = start
        .and_then(|s| {
            let (x, g) = s.split_once('-')?;
            Some((
                i64::from_str_radix(x, 16).ok()?,
                u64::from_str_radix(g, 16).ok()? as i64,
            ))
        })
        .unwrap_or((0, 0));
    sqlx::query_scalar(
        "select 'evt_' || replace(id::text, '-', '') from events
         where kind in ('task.completed', 'task.blocked')
           and (channel = 'e2' or channel like 'e2/%') and (xid, gid) > ($1, $2)",
    )
    .bind(xid)
    .bind(gid)
    .fetch_all(conn)
    .await
    .unwrap_or_default()
}

fn uuid_of(id: &str) -> uuid::Uuid {
    uuid::Uuid::parse_str(id.trim_start_matches("msg_")).expect("a message id")
}

fn epoch_in(text: &str) -> Option<u64> {
    let i = text.find("epoch=")? + 6;
    text[i..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// What the ledger says, line by line.
struct Line {
    what: String,
    task: String,
    epoch: Option<u64>,
    result: String,
}

fn ledger(p: &Path) -> Vec<Line> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some(Line {
                what: (*f.first()?).to_owned(),
                task: (*f.get(1)?).to_owned(),
                epoch: f.get(2).and_then(|e| e.parse().ok()),
                result: f.get(4).map(|s| (*s).to_owned()).unwrap_or_default(),
            })
        })
        .collect()
}

async fn check(
    conn: &mut PgConnection,
    run: &Run,
    posted: &Posted,
    rx: &Receiver,
    orphans: usize,
    settled: Option<u64>,
) -> Value {
    let mut bad: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut note = |k: &'static str, v: String| bad.entry(k).or_default().push(v);
    let mut states: BTreeMap<String, u32> = BTreeMap::new();
    let lines = ledger(&run.ledger);

    for id in &posted.ids {
        let u = uuid_of(id);
        let row = sqlx::query("select state, assignee, body from tasks where id = $1")
            .bind(u)
            .fetch_one(&mut *conn)
            .await
            .expect("a posted task is in the table");
        let state: String = row.get("state");
        let assignee: String = row.get("assignee");
        let body: Value = row.get("body");
        // F1: every task ends somewhere a person can see it.
        let fine = match state.as_str() {
            "completed" => true,
            "blocked" => !body["hold"].is_null(),
            "waiting" => {
                let open: i64 = sqlx::query_scalar(
                    "select count(*) from task_needs n join tasks d on d.id = n.need
                     where n.task = $1 and d.state <> 'completed'",
                )
                .bind(u)
                .fetch_one(&mut *conn)
                .await
                .unwrap();
                open > 0
            }
            _ => assignee.starts_with("user:") && state != "claimed",
        };
        let key = if assignee.starts_with("user:") && state != "completed" {
            format!("{state} (person)")
        } else {
            state.clone()
        };
        *states.entry(key).or_default() += 1;
        if !fine {
            note("F1 lost", format!("{id} {state} {assignee}"));
        }

        // F2, F3, F4 from the task's events in log order.
        let evs = sqlx::query(
            "select kind, seq, actor, data from events where subject = $1 order by seq",
        )
        .bind(id)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        // (epoch, claimed seq, ended seq)
        let mut spans: Vec<(u64, i64, i64)> = vec![];
        let mut live: Option<(u64, i64)> = None;
        let mut completions = 0;
        for e in &evs {
            let kind: String = e.get("kind");
            let seq: i64 = e.get("seq");
            let actor: String = e.get("actor");
            let data: Value = e.get("data");
            let state = data["state"].as_str().unwrap_or("");
            let epoch = data["epoch"].as_u64().unwrap_or(0);
            if kind == "task.completed" {
                completions += 1;
            }
            if kind == "task.claimed" {
                if let Some((e0, _)) = live {
                    note(
                        "F2 two holders",
                        format!("{id} epoch {epoch} while {e0} live"),
                    );
                }
                // Each claim must raise the epoch, or an old token of the
                // same agent would pass for the new claim's.
                if let Some(&(last, _, _)) = spans.last()
                    && epoch <= last
                {
                    note(
                        "F3 epoch not raised",
                        format!("{id} claimed at {epoch} after {last}"),
                    );
                }
                live = Some((epoch, seq));
                continue;
            }
            if let Some((e0, from)) = live {
                // A settle event's words name the epoch they were written at.
                let text = data["outcome"]["text"]
                    .as_str()
                    .or(data["reason"].as_str())
                    .unwrap_or("");
                if actor.starts_with("agent:e2/")
                    && let Some(said) = epoch_in(text)
                    && said != e0
                {
                    note(
                        "F3 stale write",
                        format!("{id} {kind} from epoch {said} during {e0}"),
                    );
                }
                if state != "claimed" || epoch != e0 {
                    spans.push((e0, from, seq));
                    live = None;
                }
            } else if actor.starts_with("agent:e2/")
                && matches!(
                    kind.as_str(),
                    "task.completed" | "task.failed" | "task.released" | "task.passed"
                )
            {
                note(
                    "F3 stale write",
                    format!("{id} {kind} by {actor} with no live claim"),
                );
            }
        }
        if let Some((e0, from)) = live {
            spans.push((e0, from, i64::MAX));
        }
        let want = usize::from(state == "completed");
        if completions != want {
            note(
                "F4 completions",
                format!("{id} {state} with {completions} task.completed"),
            );
        }
        let agent_done = lines
            .iter()
            .filter(|l| l.what == "done" && l.result == "ok" && l.task == *id)
            .count();
        if agent_done > 1 || (agent_done == 1 && state != "completed") {
            note(
                "F4 completions",
                format!("{id}: ledger has {agent_done} accepted done, state {state}"),
            );
        }

        // F3: each agent reply lies inside its own epoch's claim.
        let replies = sqlx::query(
            "select seq, text from messages where thread = $1 and id <> $1
               and author like 'agent:e2/%' and text like 'e2 epoch=%'",
        )
        .bind(u)
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        for r in &replies {
            let seq: i64 = r.get("seq");
            let text: String = r.get("text");
            let Some(e) = epoch_in(&text) else { continue };
            let inside = spans
                .iter()
                .any(|(ep, from, to)| *ep == e && seq > *from && seq < *to);
            if !inside {
                note(
                    "F3 stale write",
                    format!("{id} reply of epoch {e} at seq {seq}"),
                );
            }
        }
        let accepted = lines
            .iter()
            .filter(|l| l.what == "reply" && l.result == "ok" && l.task == *id)
            .count();
        if accepted > replies.len() {
            note(
                "F3 stale write",
                format!(
                    "{id}: ledger has {accepted} accepted replies, table {}",
                    replies.len()
                ),
            );
        }
    }

    // F5: the subscription's events, against the receiver.
    let want = subscribed_events(conn).await;
    let got = rx.ids();
    let got_set: BTreeSet<&String> = got.iter().collect();
    let want_set: BTreeSet<&String> = want.iter().collect();
    for w in want_set.difference(&got_set) {
        note("F5 webhook", format!("{w} not delivered"));
    }
    let extra = got_set.difference(&want_set).count();

    // F6: one feed entry per (post, task).
    let feed = sqlx::query(
        "select data->>'post' as p, data->>'task' as t, count(*) as n from messages
         where channel like 'feed/%' group by 1, 2",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let mut feed_entries = 0;
    for r in &feed {
        let n: i64 = r.get("n");
        feed_entries += n;
        if n > 1 {
            let p: Option<String> = r.get("p");
            let t: Option<String> = r.get("t");
            note("F6 feed", format!("{p:?} {t:?} {n} times"));
        }
    }

    // F7: each hook delivery made one message.
    let hook_msgs: Vec<String> = sqlx::query_scalar(
        "select data->'payload'->>'title' from messages where author = 'hook:e2in'",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap_or_default();
    for d in &posted.hook_deliveries {
        let n = hook_msgs
            .iter()
            .filter(|t| **t == format!("alert {d}"))
            .count();
        if n != 1 {
            note("F7 hook", format!("{d} made {n} messages"));
        }
    }

    if orphans > 0 {
        note("F8 orphans", format!("{orphans} agent processes left"));
    }
    let verdict = |k: &str| {
        let n = bad
            .iter()
            .filter(|(b, _)| b.starts_with(k))
            .map(|(_, v)| v.len())
            .sum::<usize>();
        if n == 0 {
            "pass".to_owned()
        } else {
            format!("FAIL ({n})")
        }
    };
    let verdicts: BTreeMap<&str, String> = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8"]
        .into_iter()
        .map(|k| (k, verdict(k)))
        .collect();
    let stale_refused = lines
        .iter()
        .filter(|l| matches!(l.what.as_str(), "reply" | "done" | "pass") && l.result == "no")
        .count();
    let examples: BTreeMap<&str, Vec<String>> = bad
        .iter()
        .map(|(k, v)| (*k, v.iter().take(10).cloned().collect()))
        .collect();
    let modes: BTreeMap<&str, usize> = posted.modes.values().fold(BTreeMap::new(), |mut m, x| {
        *m.entry(x.word()).or_default() += 1;
        m
    });
    json!({
        "verdicts": verdicts,
        "violations": examples,
        "settled_after_s": settled,
        "states": states,
        "modes": modes,
        "ledger": {
            "attempts_started": lines.iter().filter(|l| l.what == "start").count(),
            "writes_refused": stale_refused,
            "epochs_seen": lines.iter().filter_map(|l| l.epoch).collect::<BTreeSet<_>>().len(),
        },
        "webhooks": {"wanted": want.len(), "received": got.len(), "distinct": got_set.len(), "extra": extra},
        "feed_entries": feed_entries,
        "hook_deliveries": posted.hook_deliveries.len(),
        "orphans": orphans,
        "seed": run.seed,
    })
}

/// The webhook receiver: records each delivery's `webhook-id`, and fails
/// one in ten with 503 so the sender retries.
struct Receiver {
    url: String,
    got: Arc<Mutex<Vec<String>>>,
}

impl Receiver {
    async fn start(seed: u64) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = l.local_addr().unwrap();
        let got: Arc<Mutex<Vec<String>>> = Arc::default();
        let rng = Arc::new(Mutex::new(fastrand::Rng::with_seed(seed ^ 0xbeef)));
        let g = got.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = l.accept().await else {
                    continue;
                };
                let (g, rng) = (g.clone(), rng.clone());
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let (g, rng) = (g.clone(), rng.clone());
                        async move {
                            let id = req
                                .headers()
                                .get("webhook-id")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_owned();
                            let _ = req.into_body().collect().await;
                            let fail = rng.lock().unwrap().u32(0..10) == 0;
                            let status = if fail { 503 } else { 200 };
                            if !fail && !id.is_empty() {
                                g.lock().unwrap().push(id);
                            }
                            let mut r = Response::new(Full::new(Bytes::from_static(b"ok")));
                            *r.status_mut() = hyper::StatusCode::from_u16(status).unwrap();
                            Ok::<_, std::convert::Infallible>(r)
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(sock), svc)
                        .await;
                });
            }
        });
        Self {
            url: format!("http://{addr}/in"),
            got,
        }
    }

    fn ids(&self) -> Vec<String> {
        self.got.lock().unwrap().clone()
    }
}
