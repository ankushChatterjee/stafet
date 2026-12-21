//! The runner as a whole: its slots, drain on stop, cleaning up after a
//! crash, and the container command line.

mod common;

use std::{
    os::unix::{fs::PermissionsExt, process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use common::*;
use serde_json::json;
use stafet_runner::{
    isolation::{Container, Isolation, Places},
    orphans::Records,
    supervisor::Launch,
};

fn agent(script: &str) -> serde_json::Value {
    let cmd = sh(script);
    let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
    agent_json(&refs, json!([]))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slots_take_tasks_and_a_stop_drains_them() {
    let board = Board::start().await;
    let d = Dirs::new();
    let cfg = d.config(
        "slots: 2\ntiming: { claim_wait: 1, kill_grace: 0.3, drain: 0.5, progress_every: 0.1 }\n",
    );
    let rt = runner(&board, cfg, parts());
    board.push(task_json(&new_id(), 30, None), agent("echo quick"));
    board.push(task_json(&new_id(), 3, None), agent("sleep 300"));
    board.push(task_json(&new_id(), 3, None), agent("sleep 300"));
    let (tx, rx) = tokio::sync::watch::channel(false);
    let run = tokio::spawn(rt.run(rx));
    // Both slots busy with a sleeper, the quick one done.
    let t = Instant::now();
    while board.settled().is_empty() || board.renewals().len() < 2 {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "{:?}",
            board.settled()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tx.send(true).unwrap();
    let t = Instant::now();
    run.await.unwrap().unwrap();
    // Drain (0.5s) then TERM; well before the long-poll's own end.
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    let mut actions: Vec<_> = board.settled().into_iter().map(|s| s.0).collect();
    actions.sort();
    assert_eq!(actions, ["complete", "release", "release"]);
}

#[tokio::test]
async fn a_restart_stops_what_a_crashed_runner_left_running() {
    let d = Dirs::new();
    std::fs::create_dir_all(d.state()).unwrap();
    let records = Records::new(&d.state());

    // An agent left behind: its own group, with a child.
    let pidfile = d.path("child");
    let mut left = Command::new("/bin/sh")
        .args([
            "-c",
            &format!("sleep 300 & echo $! > {}; wait", pidfile.display()),
        ])
        .process_group(0)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let leader = left.id() as i32;
    while pids(&pidfile).is_empty() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let child = pids(&pidfile)[0];
    records.add(leader, "task", 1).unwrap();

    // A record whose pid now belongs to someone else: same number, other
    // start time. It must be left alone.
    let other = Kill(Command::new("/bin/sleep").arg("300").spawn().unwrap());
    let other_pid = other.0.id() as i32;
    let mut r = records.add(other_pid, "task", 2).unwrap();
    r.started = "Thu Jan  1 00:00:00 1970".into();
    std::fs::write(
        d.state().join(format!("attempts/{other_pid}.json")),
        serde_json::to_vec(&r).unwrap(),
    )
    .unwrap();

    let stopped = records.clean_up(Duration::from_millis(500)).await;
    let _ = left.wait();
    assert_eq!(stopped.iter().map(|r| r.pid).collect::<Vec<_>>(), [leader]);
    assert!(!alive(child), "the left child survived");
    assert!(alive(other_pid), "a reused pid was killed");
    assert!(records.list().is_empty(), "records are cleared");
}

/// Kills the process when the test ends, passed or not.
struct Kill(std::process::Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_container_gets_values_by_name_and_is_removed() {
    let d = Dirs::new();
    let bin = d.path("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = d.path("docker.log");
    let fake = bin.join("docker");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> {}\necho --- >> {}\n",
            log.display(),
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let p = |s: &str| {
        let x = d.path(s);
        std::fs::create_dir_all(&x).unwrap();
        x
    };
    let places = Places {
        workspace: p("ws"),
        package: Some(p("pkg")),
        home: p("home"),
        state_dir: p("state"),
        ports: vec![],
        name: "a1".into(),
    };
    let c = Container::new(fake.display().to_string(), "acme/agent:1".into());
    let launch = Launch {
        argv: vec!["run-agent".into(), "--fast".into()],
        env: [("STAFET_TOKEN".into(), "stf_t_value".into())].into(),
        cwd: places.workspace.clone(),
    };
    let w = c.wrap(launch, &places).unwrap();
    assert!(
        !w.argv.iter().any(|a| a.contains("stf_t_value")),
        "{:?}",
        w.argv
    );
    assert_eq!(w.env["STAFET_TOKEN"], "stf_t_value");

    let out = Command::new(&w.argv[0])
        .args(&w.argv[1..])
        .env_clear()
        .envs(&w.env)
        .output()
        .unwrap();
    assert!(out.status.success());
    c.cleanup(&places);

    let text = std::fs::read_to_string(&log).unwrap();
    let calls: Vec<Vec<&str>> = text
        .split("---\n")
        .filter(|s| !s.is_empty())
        .map(|s| s.lines().collect())
        .collect();
    let run = &calls[0];
    let real = |p: &std::path::Path| p.canonicalize().unwrap().display().to_string();
    let ws = real(&places.workspace);
    let pkg = real(places.package.as_ref().unwrap());
    let i = run.iter().position(|a| *a == "acme/agent:1").unwrap();
    assert_eq!(&run[i + 1..], ["run-agent", "--fast"]);
    let flags = run[..i].join(" ");
    for want in [
        "run --rm -i --name stafet-a1 --network host --init".to_owned(),
        format!("-v {ws}:{ws}"),
        format!("-v {pkg}:{pkg}:ro"),
        format!("-w {ws}"),
        "-e STAFET_TOKEN".to_owned(),
    ] {
        assert!(flags.contains(&want), "{want} not in {flags}");
    }
    assert_eq!(calls[1], ["rm", "-f", "stafet-a1"]);
}

#[test]
fn a_board_only_network_is_refused_for_containers() {
    let cfg: Result<stafet_runner::RunnerConfig, _> = stafet_runner::RunnerConfig::parse(&format!(
        "agents: [{AGENT}]\nstate_dir: /tmp/s\nwork_dir: /tmp/w\n\
         isolation: {{ kind: container, image: x, network: board }}\n"
    ));
    let err = match cfg {
        Ok(c) => stafet_runner::Parts::from_config(&c)
            .err()
            .map(|e| e.to_string()),
        Err(e) => Some(e.to_string()),
    };
    assert!(err.is_some_and(|e| e.contains("network")));
}

/// Starts `rt` and waits until the board has its first claim.
async fn started(
    rt: std::sync::Arc<stafet_runner::Runner>,
    board: &Board,
) -> (
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<stafet_runner::Result<()>>,
) {
    let (tx, rx) = tokio::sync::watch::channel(false);
    let run = tokio::spawn(rt.run(rx));
    let t = Instant::now();
    while board.claims() == 0 {
        assert!(t.elapsed() < Duration::from_secs(10), "no claim");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (tx, run)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_runner_stops_within_a_second() {
    let board = Board::start().await;
    board.set_idle(Duration::from_secs(30));
    let d = Dirs::new();
    let cfg = d.config("timing: { claim_wait: 30 }\n");
    let (tx, run) = started(runner(&board, cfg, parts()), &board).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = Instant::now();
    tx.send(true).unwrap();
    run.await.unwrap().unwrap();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_claim_granted_as_the_runner_stops_is_given_back() {
    let board = Board::start().await;
    // Granted when asked, answered after the stop: the board holds it.
    board.set_late(Duration::from_millis(250));
    board.push(task_json(&new_id(), 30, None), agent("echo ran"));
    let d = Dirs::new();
    let cfg = d.config("timing: { claim_wait: 30 }\n");
    let (tx, run) = started(runner(&board, cfg, parts()), &board).await;
    let t = Instant::now();
    tx.send(true).unwrap();
    run.await.unwrap().unwrap();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    let settled = board.settled();
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(settled[0].0, "release");
    assert_eq!(settled[0].1["reason"], "the runner is stopping");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_runner_claims_through_a_session_it_opens_and_ends() {
    let board = Board::start().await;
    board.set_idle(Duration::from_secs(30));
    let d = Dirs::new();
    let cfg = d.config("labels: { zone: eu }\nslots: 2\ntiming: { claim_wait: 30 }\n");
    let (tx, run) = started(runner(&board, cfg, parts()), &board).await;
    let opened = board.opened();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert_eq!(opened[0]["agents"], json!([AGENT]));
    assert_eq!(opened[0]["slots"], 2);
    assert_eq!(opened[0]["labels"]["zone"], "eu");
    assert!(
        opened[0]["labels"]["host"]
            .as_str()
            .is_some_and(|h| !h.is_empty()),
        "the machine's name is a label: {opened:?}"
    );
    assert!(board.claim_sessions().iter().all(|s| s == SESSION));
    assert!(board.ended().is_empty(), "not while it runs");
    tx.send(true).unwrap();
    run.await.unwrap().unwrap();
    assert_eq!(board.ended(), [SESSION], "stopping ends the session");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_the_server_ended_is_opened_again() {
    let board = Board::start().await;
    board.end_session_on_next_claim();
    let d = Dirs::new();
    let cfg = d.config("timing: { claim_wait: 1 }\n");
    let (tx, run) = started(runner(&board, cfg, parts()), &board).await;
    let t = Instant::now();
    while board.opened().len() < 2 {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "{:?}",
            board.opened()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tx.send(true).unwrap();
    run.await.unwrap().unwrap();
}

/// A session states, per agent, the credential names the runner holds for
/// it: names only, and only those the entry serves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_states_the_names_held_for_each_agent_and_no_value() {
    let board = Board::start().await;
    let d = Dirs::new();
    let creds = format!(
        "{}{}",
        d.credential("ALL", "value-for-all", "    expose: true\n"),
        d.credential(
            "ONE",
            "value-for-one",
            "    expose: true\n    agents: [agent:web/other]\n"
        ),
    );
    let cfg = d.config_for(
        &[AGENT, "agent:web/other"],
        &format!("{FAST}credentials:\n{creds}"),
    );
    let rt = runner(&board, cfg, parts());
    let (tx, rx) = tokio::sync::watch::channel(false);
    let run = tokio::spawn(rt.run(rx));
    let t = Instant::now();
    while board.opened().is_empty() {
        assert!(t.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tx.send(true).unwrap();
    run.await.unwrap().unwrap();
    let opened = board.opened();
    assert_eq!(
        opened[0]["credentials"],
        json!({"agent:web/fixer": ["ALL"], "agent:web/other": ["ALL", "ONE"]})
    );
    assert!(!opened[0].to_string().contains("value-for"));
}

/// A runner whose config cannot fill what an agent declares does not start
/// for it, and says which names.
#[tokio::test]
async fn a_runner_will_not_start_for_an_agent_it_cannot_fill() {
    let board = Board::start().await;
    board.declare(agent_json(&["true"], json!(["HELD", "MISSING"])));
    let d = Dirs::new();
    let cred = d.credential("HELD", "v", "    expose: true\n");
    let cfg = d.config(&format!("{FAST}credentials:\n{cred}"));
    let rt = runner(&board, cfg, parts());
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let e = rt.run(rx).await.unwrap_err().to_string();
    assert!(e.contains("MISSING") && !e.contains("HELD,"), "{e}");
    assert!(board.opened().is_empty(), "no session was opened");
}

/// Uses are queued for the board in order and sent in batches by session;
/// a board that is down keeps them for the next flush, none lost, none twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_audit_queues_and_sends_in_order_and_keeps_what_the_board_refused() {
    use stafet_client::proto::{Id, IdKind, api::credentials::ReportedUse};
    let board = Board::start().await;
    let client = stafet_client::Client::builder(board.fake.url())
        .credential(stafet_client::StaticToken::new("stf_a_account"))
        .build()
        .unwrap();
    let audit = stafet_runner::Audit::new(client);
    let (s1, s2) = (Id::new(IdKind::Session), Id::new(IdKind::Session));
    let task = Id::new(IdKind::Message);
    let use_of = |path: &str| ReportedUse {
        credential: "GH".into(),
        agent: AGENT.parse().unwrap(),
        task,
        epoch: 1,
        host: "api.example.com".into(),
        method: "GET".into(),
        path: path.into(),
        allowed: true,
        reason: None,
    };
    audit.record(s1, use_of("/1"));
    audit.record(s1, use_of("/2"));
    audit.record(s2, use_of("/3"));
    board.fake.set_down(true);
    audit.flush().await;
    assert_eq!(audit.queued(), 3, "kept for the next flush");
    assert!(board.uses().is_empty());
    board.fake.set_down(false);
    audit.flush().await;
    assert_eq!(audit.queued(), 0);
    let got: Vec<_> = board
        .uses()
        .iter()
        .map(|u| {
            (
                u["session"].as_str().unwrap().to_owned(),
                u["path"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            (s1.to_string(), "/1".to_owned()),
            (s1.to_string(), "/2".to_owned()),
            (s2.to_string(), "/3".to_owned())
        ]
    );
}
