//! One attempt against a scripted board, with real processes: how it is
//! settled, and when it is stopped.

mod common;

use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use stafet_crypto::mldsa::SigningKey;
use stafet_runner::Ended;

async fn setup(extra: &str) -> (Board, Dirs, std::sync::Arc<stafet_runner::Runner>) {
    let key = SigningKey::generate().unwrap();
    let board = Board::start(&key).await;
    let dirs = Dirs::new();
    let timing = if extra.contains("timing:") { "" } else { FAST };
    let cfg = dirs.config(&board.fake.url(), &format!("{timing}{extra}"));
    let rt = runner(cfg, key, parts());
    (board, dirs, rt)
}

fn agent(script: &str) -> serde_json::Value {
    let cmd = sh(script);
    let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
    agent_json(&refs, json!([]))
}

#[tokio::test]
async fn exit_0_completes_with_the_end_of_stdout() {
    let (board, _d, rt) = setup("").await;
    board.push(
        task_json(&new_id(), 30, None),
        agent("echo working; echo done"),
    );
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let s = board.settled();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].0, "complete");
    assert_eq!(s[0].1["text"], "working\ndone\n");
}

#[tokio::test]
async fn exit_75_releases_and_others_fail_with_a_retry() {
    let (board, _d, rt) = setup("").await;
    board.push(task_json(&new_id(), 30, None), agent("exit 75"));
    assert_eq!(run_one(&rt).await, Ended::Released);
    board.push(
        task_json(&new_id(), 30, None),
        agent("echo oops >&2; exit 3"),
    );
    assert_eq!(
        run_one(&rt).await,
        Ended::Failed(stafet_client::proto::api::tasks::FailKind::Error)
    );
    let s = board.settled();
    assert_eq!(s[0].0, "release");
    assert_eq!(s[1].0, "fail");
    assert_eq!(s[1].1["retry"], true);
    assert_eq!(s[1].1["kind"], "error");
    let text = s[1].1["text"].as_str().unwrap();
    assert!(
        text.contains("exited with 3") && text.contains("oops"),
        "{text}"
    );
}

#[tokio::test]
async fn an_agent_that_settled_its_task_is_not_overwritten() {
    let (board, _d, rt) = setup("").await;
    let script = r#"curl -sf -X POST "$STAFET_URL/v1/tasks/$STAFET_TASK/complete" \
        -H "Authorization: Bearer $STAFET_TOKEN" -H 'content-type: application/json' \
        -d '{"text":"done by the agent"}' >/dev/null || exit 9
        echo 'not the result'; exit 1"#;
    let id = new_id();
    board.push(task_json(&id, 30, None), agent(script));
    assert_eq!(run_one(&rt).await, Ended::SettledByAgent);
    let s = board.settled();
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0].1["text"], "done by the agent");
    // The runner did not even try: it read the task and saw it settled.
    for action in ["complete", "fail", "release"] {
        let tried = board
            .fake
            .requests_to("POST", &format!("/tasks/{id}/{action}"));
        let by_runner = tried
            .iter()
            .filter(|r| {
                r.header("user-agent")
                    .is_some_and(|u| u.starts_with("stafet"))
            })
            .count();
        assert_eq!(by_runner, 0, "the runner tried to {action}");
    }
}

#[tokio::test]
async fn the_environment_is_built_up_not_passed_on() {
    let (board, _d, rt) = setup("env: [CARGO_PKG_NAME]\n").await;
    // Cargo gives every test process these; the agent must not see them.
    assert!(std::env::var("CARGO_MANIFEST_DIR").is_ok());
    let id = new_id();
    board.push(
        task_json(&id, 30, None),
        agent("env; cat \"$STAFET_BRIEF\" | head -1"),
    );
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let out = board.settled()[0].1["text"].as_str().unwrap().to_owned();
    let names: Vec<_> = out
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k))
        .collect();
    assert!(!names.contains(&"CARGO_MANIFEST_DIR"), "{out}");
    assert!(names.contains(&"CARGO_PKG_NAME"), "named in env: {out}");
    assert!(out.contains(&format!("STAFET_TASK={id}")));
    assert!(out.contains("STAFET_TOKEN=stf_t_"));
    assert!(
        out.contains("(instructions)"),
        "the brief marks instructions: {out}"
    );
    for n in names.iter().filter(|n| !n.starts_with("STAFET_")) {
        assert!(
            [
                "PATH",
                "HOME",
                "LANG",
                "CARGO_PKG_NAME",
                "PWD",
                "SHLVL",
                "_",
                "OLDPWD"
            ]
            .contains(n),
            "{n} leaked"
        );
    }
}

#[tokio::test]
async fn output_past_the_cap_is_bounded() {
    let (board, _d, rt) = setup("timing: { claim_wait: 1, output_bytes: 1024 }\n").await;
    let script = "head -c 5000000 /dev/zero | tr '\\0' a; printf END";
    board.push(task_json(&new_id(), 30, None), agent(script));
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let text = board.settled()[0].1["text"].as_str().unwrap().to_owned();
    assert_eq!(text.len(), 1024);
    assert!(text.ends_with("aaaEND"));
}

#[tokio::test]
async fn a_refused_renewal_stops_the_whole_group_at_once() {
    let (board, d, rt) = setup("").await;
    board.set_renew(Renew::Refuse);
    let pids = d.path("pids");
    // A child that ignores TERM, and grandchildren below it.
    let script = format!(
        "sh -c 'trap \"\" TERM; sleep 300 & echo $! >> {p}; while :; do sleep 0.1; done' &
         echo $! >> {p}; sleep 300 & echo $! >> {p}; echo $$ >> {p}; wait",
        p = pids.display()
    );
    // A 3 second lease is renewed after one.
    board.push(task_json(&new_id(), 3, None), agent(&script));
    let t = Instant::now();
    let ended = run_one(&rt).await;
    assert!(
        matches!(ended, Ended::Lost(ref w) if w.contains("refused")),
        "{ended:?}"
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    let ps = common::pids(&pids);
    assert_eq!(ps.len(), 4, "{ps:?}");
    for p in ps {
        assert!(!alive(p), "{p} survived");
    }
    assert!(board.settled().is_empty(), "a lost claim is not settled");
}

#[tokio::test]
async fn no_answer_past_the_lease_stops_it() {
    let (board, d, rt) = setup("").await;
    let pids = d.path("pids");
    let script = format!("echo $$ > {}; sleep 300", pids.display());
    board.push(task_json(&new_id(), 2, None), agent(&script));
    let claim = {
        let req = stafet_client::proto::api::tasks::ClaimRequest {
            agents: vec![AGENT.parse().unwrap()],
            ..Default::default()
        };
        rt.client().tasks().claim(&req).await.unwrap()
    };
    let started = Instant::now();
    let fake = &board.fake;
    let ended = tokio::join!(stafet_runner::run_claim(rt.clone(), claim), async {
        // Down once the brief is read and the process runs.
        while common::pids(&pids).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fake.set_down(true);
    })
    .0
    .unwrap();
    let took = started.elapsed();
    assert!(
        matches!(ended, Ended::Lost(ref w) if w.contains("could not be reached")),
        "{ended:?}"
    );
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(4),
        "{took:?}"
    );
    assert!(!alive(common::pids(&pids)[0]));
}

#[tokio::test]
async fn renewals_carry_what_the_agent_spent() {
    let (board, _d, rt) = setup("").await;
    let script = "echo 2.5 > \"$STAFET_SPEND\"; sleep 1.5";
    board.push(task_json(&new_id(), 3, None), agent(script));
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let r = board.renewals();
    assert!(!r.is_empty());
    assert_eq!(r[0]["spent_usd"], 2.5);
}

#[tokio::test]
async fn no_progress_fails_it_as_stalled() {
    let (board, _d, rt) =
        setup("timing: { claim_wait: 1, stall: 0.5, progress_every: 0.1, kill_grace: 0.2 }\n")
            .await;
    board.push(
        task_json(&new_id(), 30, None),
        agent("echo start; sleep 300"),
    );
    let t = Instant::now();
    assert_eq!(
        run_one(&rt).await,
        Ended::Failed(stafet_client::proto::api::tasks::FailKind::Stalled)
    );
    assert!(t.elapsed() < Duration::from_secs(5));
    // Writing in the workspace counts as progress.
    let busy = "for i in 1 2 3 4 5 6 7 8; do echo $i > f; sleep 0.2; done";
    board.push(task_json(&new_id(), 30, None), agent(busy));
    assert_eq!(run_one(&rt).await, Ended::Completed);
}

#[tokio::test]
async fn the_check_decides_completion() {
    let (board, _d, rt) = setup("").await;
    board.push(
        task_json(&new_id(), 30, Some(vec!["/bin/sh", "-c", "test -f made"])),
        agent("touch made"),
    );
    assert_eq!(run_one(&rt).await, Ended::Completed);
    assert_eq!(board.settled()[0].1["check"], json!({"exit": 0}));
    board.push(
        task_json(&new_id(), 30, Some(vec!["/bin/sh", "-c", "test -f made"])),
        agent("true"),
    );
    assert_eq!(
        run_one(&rt).await,
        Ended::Failed(stafet_client::proto::api::tasks::FailKind::Check)
    );
}

#[tokio::test]
async fn a_command_that_cannot_start_fails_the_task() {
    let (board, _d, rt) = setup("").await;
    let a = agent_json(&["/nonexistent/agent"], json!([]));
    board.push(task_json(&new_id(), 30, None), a);
    assert_eq!(
        run_one(&rt).await,
        Ended::Failed(stafet_client::proto::api::tasks::FailKind::Error)
    );
    let text = board.settled()[0].1["text"].as_str().unwrap().to_owned();
    assert!(text.contains("/nonexistent/agent"), "{text}");
}

#[tokio::test]
async fn a_pinned_agent_finds_its_package_folder() {
    let key = SigningKey::generate().unwrap();
    let board = Board::start(&key).await;
    let dirs = Dirs::new();
    let checkout = dirs.path("checkout");
    let folder = checkout.join("agents/fixer");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("prompt.md"), "fix it\n").unwrap();
    let sha256 = stafet_crypto::tree::hash_tree(&folder).unwrap();
    let mut parts = parts();
    parts.packages = Box::new(stafet_runner::package::DirSource {
        dirs: [("acme/web".to_owned(), checkout.clone())].into(),
    });
    let rt = runner(dirs.config(&board.fake.url(), FAST), key, parts);
    let mut a = agent("cat \"$STAFET_PACKAGE/prompt.md\"; echo \"$STAFET_PACKAGE\"");
    a["source"] = json!({"repo": "acme/web", "commit": "0".repeat(40),
        "path": "agents/fixer", "sha256": sha256});
    board.push(task_json(&new_id(), 30, None), a);
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let out = board.settled()[0].1["text"].as_str().unwrap().to_owned();
    assert_eq!(out.trim_end(), format!("fix it\n{}", folder.display()));
}

#[tokio::test]
async fn a_harness_gets_the_agents_permissions_and_the_runners_harnesses() {
    let key = SigningKey::generate().unwrap();
    let board = Board::start(&key).await;
    let dirs = Dirs::new();
    // Stands in for `stafet acp`: says what it was started with.
    let bin = dirs.path("fake-stafet");
    std::fs::write(
        &bin,
        "#!/bin/sh\necho \"$* $STAFET_MODEL $STAFET_ACP_POLICY $STAFET_ACP_HARNESSES\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let extra = format!(
        "{FAST}stafet_bin: {}\nharnesses: {{ mine: [my-acp, --stdio] }}\n",
        bin.display()
    );
    let rt = runner(dirs.config(&board.fake.url(), &extra), key, parts());
    let mut a = agent("true");
    a["run"] = json!({"harness": "mine", "model": "m-1", "permissions": {"execute": "allow", "default": "deny"}});
    board.push(task_json(&new_id(), 30, None), a);
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let out = board.settled()[0].1["text"].as_str().unwrap().to_owned();
    assert_eq!(
        out.trim_end(),
        r#"acp mine m-1 {"default":"deny","execute":"allow"} {"mine":["my-acp","--stdio"]}"#
    );
}

/// The proxy's uses reach the audit with the renewals, while the attempt
/// still runs, so a runner killed mid-attempt has already reported them.
#[tokio::test]
async fn proxy_uses_are_reported_with_each_renewal() {
    let key = SigningKey::generate().unwrap();
    let board = Board::start(&key).await;
    let (up_addr, cert, _seen) = upstream::upstream();
    board.add_secret(
        "GH",
        upstream::SECRET,
        json!({"hosts": ["api.example.com"]}),
    );
    let dirs = Dirs::new();
    let cfg = dirs.config(&board.fake.url(), FAST);
    let mut p = parts();
    p.upstream =
        stafet_runner::upstream_client(&[cert], &[("api.example.com".into(), up_addr)]).unwrap();
    let rt = runner(cfg, key, p);
    let cmd = sh(
        r#"curl -sf -m 3 "$STAFET_PROXY_GH/api.example.com/repos/acme/echo" >/dev/null; sleep 3"#,
    );
    let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
    board.push(
        task_json(&new_id(), 3, None),
        agent_json(&refs, json!([{"name": "GH"}])),
    );
    let run = tokio::spawn(async move { run_one(&rt).await });
    let began = Instant::now();
    while board.uses().is_empty() && began.elapsed() < Duration::from_secs(6) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(board.settled().is_empty(), "reported only once it ended");
    assert_eq!(board.uses().len(), 1);
    assert_eq!(run.await.unwrap(), Ended::Completed);
    assert_eq!(board.uses().len(), 1, "a use is reported once");
}
