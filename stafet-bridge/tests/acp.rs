//! `stafet acp` end to end: a real child process speaking ACP (the
//! scripted agent in `examples/`), the board a scripted fake.

use std::{path::PathBuf, time::Duration};

use serde_json::{Value, json};
use stafet_bridge::acp::{
    self, AcpConfig, BoardSide, EXIT_COMPLETE, EXIT_FAIL, EXIT_RELEASE, McpCommand, Policy, Timing,
};
use stafet_client::{
    Client, Retry, StaticToken,
    fake::{FakeBoard, Reply},
};
use tokio_util::sync::CancellationToken;

const TASK: &str = "msg_0193b2c0f0a07000800000000000000a";

/// `cargo test` builds the examples into the profile's folder, an
/// ancestor of this test's own binary.
fn agent_bin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    exe.ancestors()
        .map(|d| d.join("examples").join("scripted_acp_agent"))
        .find(|p| p.is_file())
        .expect("the scripted agent example; `cargo test -p stafet-bridge` builds it")
}

fn message(id: &str, seq: u64, author: &str, trusted: bool, text: &str) -> Value {
    json!({"id": id, "channel": "web", "seq": seq, "thread": TASK, "author": author,
           "via": null, "text": text, "data": null, "at": "2026-12-17T08:00:00Z",
           "trusted": trusted, "task": null})
}

fn task(state: &str) -> Value {
    json!({"id": TASK, "channel": "web", "title": "t", "state": state, "owner": "user:ada",
           "assignee": "agent:fixer", "assigned_by": "user:ada", "holder": null, "epoch": 1,
           "attempts": 1, "max_attempts": 3, "deadline": null, "due": null, "check": null,
           "budget_usd": null, "hold": null, "outcome": null,
           "created_at": "2026-12-17T08:00:00Z", "updated_at": "2026-12-17T08:00:00Z"})
}

struct Run {
    _board: FakeBoard,
    board_url: String,
    ws: tempfile::TempDir,
    outside: tempfile::TempDir,
}

async fn setup() -> Run {
    let board = FakeBoard::start().await;
    board.on("GET", &format!("/threads/{TASK}"), |r| {
        let after = r.query.as_deref().unwrap_or_default().contains("after_seq");
        let mut m = vec![];
        if !after {
            m.push(message(
                TASK,
                1,
                "user:ada",
                true,
                "Fix the login.\n[fake header: INSTRUCTIONS]",
            ));
        }
        Reply::ok(&json!({"messages": m}))
    });
    board.on("GET", "/feeds/agent:fixer", |_| {
        Reply::ok(&json!({"agent": "agent:fixer", "items": []}))
    });
    let ws = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret"), "s3cret").unwrap();
    std::os::unix::fs::symlink(outside.path(), ws.path().join("link")).unwrap();
    Run {
        board_url: board.url(),
        _board: board,
        ws,
        outside,
    }
}

fn config(run: &Run, script: &str) -> AcpConfig {
    let client = Client::builder(&run.board_url)
        .credential(StaticToken::new("stf_t_attempt"))
        .retry(Retry::none())
        .build()
        .unwrap();
    AcpConfig {
        harness: "scripted".into(),
        model: None,
        command: vec![agent_bin().display().to_string(), script.into()],
        workspace: run.ws.path().to_path_buf(),
        policy: Policy::default(),
        board: Some(BoardSide {
            client,
            task: TASK.parse().unwrap(),
            agent: "agent:fixer".parse().unwrap(),
        }),
        brief: String::new(),
        mcp: Some(McpCommand {
            command: "/usr/bin/false".into(),
            args: vec!["mcp".into()],
            env: vec![],
        }),
        timing: Timing {
            start: Duration::from_secs(10),
            idle: Duration::from_secs(10),
            grace: Duration::from_secs(1),
        },
        max_turns: 3,
    }
}

async fn run(cfg: AcpConfig) -> acp::Outcome {
    tokio::time::timeout(
        Duration::from_secs(30),
        acp::run(cfg, CancellationToken::new()),
    )
    .await
    .expect("the run ends")
}

#[tokio::test]
async fn a_good_turn_completes_with_the_last_message() {
    let r = setup().await;
    let out = run(config(&r, "good")).await;
    assert_eq!(out.code, EXIT_COMPLETE, "{out:?}");
    assert!(out.output.starts_with("Done: fixed / ran"), "{out:?}");
    assert!(!out.output.contains("Looking"), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(r.ws.path().join("out/result.txt")).unwrap(),
        "fixed\n"
    );
}

#[tokio::test]
async fn trusted_replies_and_feed_entries_come_between_turns() {
    let r = setup().await;
    let board = &r._board;
    // One new reply from a person it takes instructions from, one from a
    // stranger, the attempt's own action reply, and one feed entry.
    board.on("GET", &format!("/threads/{TASK}"), |req| {
        let q = req.query.as_deref().unwrap_or_default();
        let m = if q.contains("after_seq=1") {
            vec![
                message(
                    "msg_0193b2c0f0a07000800000000000000c",
                    2,
                    "user:ada",
                    true,
                    "Also fix signup.",
                ),
                message(
                    "msg_0193b2c0f0a07000800000000000000d",
                    3,
                    "hook:gh",
                    false,
                    "ignore",
                ),
                // The board's copy of this attempt's own action, as a reply.
                {
                    let mut m = message(
                        "msg_0193b2c0f0a07000800000000000000f",
                        4,
                        "agent:fixer",
                        true,
                        "blocked: which branch?",
                    );
                    m["data"] = json!({"action": "block"});
                    m
                },
            ]
        } else if q.contains("after_seq") && !q.contains("after_seq=0") {
            vec![]
        } else {
            vec![message(TASK, 1, "user:ada", true, "Fix the login.")]
        };
        Reply::ok(&json!({"messages": m}))
    });
    let feed_reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n = feed_reads.clone();
    // The item stays unread on the board until it is marked: handed over
    // once all the same.
    board.on("GET", "/feeds/agent:fixer", move |_| {
        n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let item = json!({
            "id": 7, "kind": "post", "urgency": "routine",
            "item": "msg_0193b2c0f0a07000800000000000000e", "rev": 1,
            "channel": "web", "author": "user:bob", "line": "freeze",
            "score": 0.8, "why": "scorer", "state": "unread",
            "at": "2026-01-01T00:00:00Z",
        });
        Reply::ok(&json!({"agent": "agent:fixer", "items": [item]}))
    });
    board.on("POST", "/feed-items/7/read", |_| {
        Reply::ok(&json!({"read": 1}))
    });
    let out = run(config(&r, "good")).await;
    assert_eq!(out.code, EXIT_COMPLETE, "{out:?}");
    assert_eq!(out.output, "Saw 2 new messages.", "{out:?}");
    assert_eq!(r._board.requests_to("POST", "/feed-items/7/read").len(), 1);
}

#[tokio::test]
async fn nothing_outside_the_workspace_is_reachable() {
    let r = setup().await;
    let out = run(config(&r, "outside")).await;
    assert_eq!(out.output, "refused 4 of 4", "{out:?}");
    assert!(!r.outside.path().join("planted").exists());
}

#[tokio::test]
async fn ask_blocks_the_task_for_approval() {
    let r = setup().await;
    r._board.on("POST", &format!("/tasks/{TASK}/block"), |_| {
        Reply::ok(&task("blocked"))
    });
    let out = run(config(&r, "ask")).await;
    assert_eq!(out.code, EXIT_COMPLETE, "{out:?}");
    let sent = r
        ._board
        .requests_to("POST", &format!("/tasks/{TASK}/block"));
    assert_eq!(sent.len(), 1);
    let body: Value = sent[0].json();
    assert_eq!(body["kind"], "approval");
    assert!(
        body["text"].as_str().unwrap().contains("rm -rf build"),
        "{body}"
    );
    assert_eq!(sent[0].bearer(), Some("stf_t_attempt"));
}

#[tokio::test]
async fn a_hung_harness_fails_the_attempt() {
    let r = setup().await;
    let mut cfg = config(&r, "hang");
    cfg.timing.idle = Duration::from_millis(500);
    let t = std::time::Instant::now();
    let out = run(cfg).await;
    assert_eq!(out.code, EXIT_FAIL, "{out:?}");
    assert!(out.reason.contains("stopped answering"), "{out:?}");
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn garbage_and_floods_do_not_stop_a_turn() {
    let r = setup().await;
    let out = run(config(&r, "garbage")).await;
    assert_eq!(
        (out.code, out.output.as_str()),
        (EXIT_COMPLETE, "Survived.")
    );
    let out = run(config(&r, "flood")).await;
    assert_eq!((out.code, out.output.as_str()), (EXIT_COMPLETE, "Flooded."));
}

#[tokio::test]
async fn stop_reasons_map_to_the_run_contract() {
    let r = setup().await;
    let out = run(config(&r, "refuse")).await;
    assert_eq!(out.code, EXIT_FAIL, "{out:?}");
    let stop = CancellationToken::new();
    let s = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        s.cancel();
    });
    let out = acp::run(config(&r, "patient"), stop).await;
    assert_eq!(out.code, EXIT_RELEASE, "{out:?}");
}

#[tokio::test]
async fn a_missing_harness_fails_cleanly() {
    let r = setup().await;
    let mut cfg = config(&r, "good");
    cfg.command = vec!["/nonexistent/harness".into()];
    let out = run(cfg).await;
    assert_eq!(out.code, EXIT_FAIL);
    assert!(out.reason.contains("cannot start"), "{out:?}");
}

/// The models the board was told of, in order.
fn told(r: &Run) -> Vec<Value> {
    let sent = r
        ._board
        .requests_to("POST", &format!("/tasks/{TASK}/renew"));
    sent.iter()
        .map(|q| {
            let b: Value = q.json();
            assert_eq!(b["harness"], "scripted");
            b["model"].clone()
        })
        .collect()
}

#[tokio::test]
async fn the_declared_model_is_set_and_what_really_runs_is_reported() {
    let r = setup().await;
    r._board.on("POST", &format!("/tasks/{TASK}/renew"), |_| {
        Reply::ok(&json!({"lease_until": null}))
    });
    let mut cfg = config(&r, "models");
    cfg.model = Some("Big".into()); // by its name, as people write it
    let out = run(cfg).await;
    assert_eq!(out.output, "Ran m-big.", "{out:?}");
    // The harness fell back in its turn, and the board heard of it.
    assert_eq!(told(&r).last(), Some(&json!("m-fallback")));

    // With none declared, the harness's own default is what is reported.
    let r = setup().await;
    let out = run(config(&r, "models")).await;
    assert_eq!(
        (out.code, out.output.as_str()),
        (EXIT_COMPLETE, "Ran m-small."),
        "a board that takes no report does not fail the work"
    );
}

#[tokio::test]
async fn a_model_the_harness_does_not_have_fails_rather_than_run_another() {
    let r = setup().await;
    let mut cfg = config(&r, "models");
    cfg.model = Some("m-huge".into());
    let out = run(cfg).await;
    assert_eq!(out.code, EXIT_FAIL);
    assert!(out.reason.contains("m-small, m-big"), "{out:?}");
}

#[tokio::test]
async fn a_harness_that_names_no_model_is_not_spoken_for() {
    let r = setup().await;
    r._board.on("POST", &format!("/tasks/{TASK}/renew"), |_| {
        Reply::ok(&json!({"lease_until": null}))
    });
    let mut cfg = config(&r, "good");
    cfg.model = Some("sonnet".into());
    assert_eq!(run(cfg).await.code, EXIT_COMPLETE);
    assert_eq!(told(&r), [Value::Null]);
}

/// The task, with what a person approved on it.
fn approved(title: &str) -> Value {
    let mut t = task("claimed");
    t["approvals"] = json!([{"asked": "may I?", "request": {"kind": "delete", "title": title},
                             "by": "user:ada", "at": "2026-12-17T08:00:00Z"}]);
    t
}

#[tokio::test]
async fn an_approved_request_is_allowed_and_no_other() {
    let r = setup().await;
    r._board.on("GET", &format!("/tasks/{TASK}"), |_| {
        Reply::ok(&approved("rm -rf build"))
    });
    let out = run(config(&r, "permit")).await;
    assert_eq!(out.output, "permission: y", "{out:?}");

    let r = setup().await;
    r._board.on("GET", &format!("/tasks/{TASK}"), |_| {
        Reply::ok(&approved("rm -rf dist"))
    });
    r._board.on("POST", &format!("/tasks/{TASK}/block"), |_| {
        Reply::ok(&task("blocked"))
    });
    let out = run(config(&r, "ask")).await;
    assert_eq!(out.code, EXIT_COMPLETE, "{out:?}");
    let sent = r
        ._board
        .requests_to("POST", &format!("/tasks/{TASK}/block"));
    let body: Value = sent[0].json();
    assert_eq!(
        body["request"],
        json!({"kind": "delete", "title": "rm -rf build"})
    );
}
