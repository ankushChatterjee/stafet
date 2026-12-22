//! Each kind of failure: its exit code, its one line on stderr, its ways
//! out, and the same as one JSON document with `--json`. And the shapes
//! `--json` gives programs.

mod common;

use common::*;
use serde_json::Value;
use stafet_testkit::TestServer;

const MISSING: &str = "msg_0193b2c0f0a07000800000000000000a";

#[tokio::test(flavor = "multi_thread")]
async fn not_signed_in_is_misuse_with_a_way_out() {
    let m = Machine::new();
    let o = m.run(&["task", "list"]).await;
    assert_eq!(o.code, 2);
    assert_eq!(o.stdout, "");
    assert!(
        o.stderr
            .starts_with("error: not signed in\n\n  stafet login"),
        "{}",
        o.stderr
    );
    let j = m.run(&["--json", "task", "list"]).await;
    assert_eq!(j.code, 2);
    let e = j.err_json();
    assert_eq!(e["error"]["reason"], "not_signed_in");
    assert_eq!(e["error"]["ways"].as_array().unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_arguments_are_misuse() {
    let m = Machine::new()
        .with("STAFET_URL", "http://127.0.0.1:9")
        .with("STAFET_TOKEN", "t");
    for args in [
        &["task", "show", "not-an-id"][..],
        &["post", "Bad Channel!", "x"],
        &["task", "frobnicate"],
        &["task", "new", "web", "x", "--deadline", "soon"],
    ] {
        let o = m.run(args).await;
        assert_eq!(o.code, 2, "{args:?}: {}", o.all());
        assert!(o.stderr.starts_with("error: "), "{args:?}: {}", o.stderr);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_boards_refusals_are_errors_said_as_what_failed() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let o = p.run(&["task", "show", MISSING]).await;
    assert_eq!(o.code, 1);
    assert!(
        o.stderr.starts_with("error: cannot show the task: "),
        "{}",
        o.stderr
    );
    let e = p.run(&["--json", "task", "show", MISSING]).await.err_json();
    assert_eq!(e["error"]["reason"], "not_found");

    let agent = agent_machine(&p, &s, "echo").await;
    let o = agent
        .run(&["--json", "team", "demo", "--member", "user:eve"])
        .await;
    assert_eq!(o.code, 1);
    assert_eq!(o.err_json()["error"]["reason"], "forbidden");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_that_ended_says_so_and_is_forgotten() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let agent = agent_machine(&p, &s, "echo").await;
    let id = id_of(
        &p.run(&[
            "--json",
            "task",
            "new",
            "demo",
            "x",
            "--for",
            "agent:demo/echo",
        ])
        .await
        .ok(),
    );
    agent.run(&["task", "claim"]).await.ok();
    p.run(&["task", "preempt", &id, "--reason", "wrong agent"])
        .await
        .ok();
    let o = agent.run(&["--json", "task", "done", &id, "late"]).await;
    assert_eq!(o.code, 1);
    assert_eq!(
        o.err_json()["error"]["reason"],
        "stale_claim",
        "{}",
        o.stderr
    );
    assert!(
        !agent
            .state()
            .join("claims")
            .join(format!("{id}.json"))
            .exists()
    );
    // With no claim here and no STAFET_TOKEN, holder commands say how to
    // get one.
    let o = p.run(&["task", "renew", &id]).await;
    assert_eq!(o.code, 2, "{}", o.all());
    assert!(
        o.stderr.contains(&format!("no claim on {id} here")),
        "{}",
        o.stderr
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_whose_token_lapsed_is_an_ended_claim_not_a_sign_in() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let agent = agent_machine(&p, &s, "echo").await;
    let id = id_of(
        &p.run(&[
            "--json",
            "task",
            "new",
            "demo",
            "x",
            "--for",
            "agent:demo/echo",
        ])
        .await
        .ok(),
    );
    agent.run(&["task", "claim"]).await.ok();
    // The board no longer knows the kept claim's token, as when its lease
    // ran out while the agent worked (a token the board never minted
    // answers the same 401).
    let file = agent.state().join("claims").join(format!("{id}.json"));
    let mut kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    kept["token"] = "stf_t_lapsed".into();
    std::fs::write(&file, kept.to_string()).unwrap();

    let o = agent.run(&["--json", "task", "done", &id, "late"]).await;
    assert_eq!(o.code, 1, "{}", o.all());
    let e = &o.err_json()["error"];
    assert_eq!(e["reason"], "stale_claim", "{}", o.stderr);
    let ways = e["ways"].to_string();
    assert!(ways.contains("task claim --id"), "{ways}");
    assert!(!ways.contains("login"), "not a sign-in problem: {ways}");
    assert!(!file.exists(), "the ended claim is forgotten");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_server_is_an_error_with_a_way_out() {
    let m = Machine::new()
        .with("STAFET_URL", "http://127.0.0.1:9")
        .with("STAFET_TOKEN", "stf_a_x");
    let o = m.run(&["--json", "channels"]).await;
    assert_eq!(o.code, 1);
    let e = o.err_json();
    assert_eq!(e["error"]["reason"], "unreachable");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("cannot list channels: ")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn wait_says_completed_failed_and_timed_out_apart() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let new = |text: &'static str| {
        let p = &p;
        async move {
            id_of(
                &p.run(&["--json", "task", "new", "w", text, "--for", "user:admin"])
                    .await
                    .ok(),
            )
        }
    };
    let (a, b, c) = (new("a").await, new("b").await, new("c").await);
    p.run(&["task", "done", &a, "fine"]).await.ok();
    p.run(&["task", "fail", &b, "no"]).await.ok();
    assert_eq!(p.run(&["task", "wait", &a]).await.code, 0);
    let failed = p.run(&["task", "wait", &b]).await;
    assert_eq!(failed.code, 1);
    assert!(
        failed.stderr.starts_with(&format!("error: {b} failed: no")),
        "{}",
        failed.stderr
    );
    let waited = std::time::Instant::now();
    let late = p.run(&["task", "wait", &c, "--timeout", "2s"]).await;
    assert_eq!(late.code, 124, "{}", late.all());
    assert!(waited.elapsed().as_secs_f64() >= 1.9);

    // A change while waiting ends the wait at once.
    let p2 = Machine {
        home: tempfile::tempdir().unwrap(),
        env: p.env.clone(),
    };
    let waiter = tokio::spawn({
        let c = c.clone();
        async move { p2.run(&["task", "wait", &c, "--timeout", "30s"]).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    p.run(&["task", "done", &c, "now"]).await.ok();
    let w = waiter.await.unwrap();
    assert_eq!(w.code, 0, "{}", w.all());
}

#[tokio::test(flavor = "multi_thread")]
async fn tail_streams_a_line_per_event_until_interrupted() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let mut child = p
        .command(&["--json", "tail", "feed"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    p.run(&["post", "feed", "one"]).await.ok();
    p.run(&["post", "feed", "two"]).await.ok();
    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
    let pid = child.id().to_string();
    std::process::Command::new("kill")
        .args(["-INT", &pid])
        .status()
        .unwrap();
    let out = tokio::task::spawn_blocking(move || {
        let _ = child.wait();
        let mut s = String::new();
        use std::io::Read;
        child.stdout.take().unwrap().read_to_string(&mut s).unwrap();
        (child.wait().unwrap().code(), s)
    })
    .await
    .unwrap();
    assert_eq!(out.0, Some(130));
    let lines: Vec<Value> = out
        .1
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{}", out.1);
    assert!(
        lines
            .iter()
            .all(|e| e["kind"] == "message.posted" && e["channel"] == "feed")
    );
}

/// How an orchestrator that is no agent of the board hears of its workers:
/// it waits, acts, and waits again from where it stopped.
#[tokio::test(flavor = "multi_thread")]
async fn tail_wait_returns_what_others_did_and_where_to_go_on() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let bo = s.caller("user:bo").await;
    s.grant("user:bo", stafet_proto::Verb::Post, "channel:swarm")
        .await;
    s.grant("user:bo", stafet_proto::Verb::Read, "channel:swarm")
        .await;
    let say = |t: &'static str| {
        let bo = &bo;
        async move {
            let r = bo
                .post("/channels/swarm/messages", &serde_json::json!({"text": t}))
                .await;
            assert_eq!(r.status, 201, "{:?}", r.body);
            r.body["id"].as_str().unwrap().to_owned()
        }
    };
    let tail = |args: &[&str]| {
        let mut a = vec!["--json", "tail", "swarm", "--wait"];
        a.extend_from_slice(args);
        a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()
    };
    let run = |a: Vec<String>| {
        let p = &p;
        async move {
            let a: Vec<&str> = a.iter().map(String::as_str).collect();
            p.run(&a).await.ok().json()
        }
    };

    // Its own events alone do not end a wait.
    p.run(&["post", "swarm", "mine"]).await.ok();
    let none = run(tail(&["1s", "--from-start"])).await;
    assert_eq!(none["events"], serde_json::json!([]));
    let after = none["cursor"].as_str().unwrap().to_owned();

    // What came between two waits is not lost, and is told once.
    let first = say("one").await;
    let got = run(tail(&["20s", "--after", &after])).await;
    assert_eq!(got["events"].as_array().unwrap().len(), 1, "{got}");
    assert_eq!(got["events"][0]["subject"], first.as_str());
    let after = got["cursor"].as_str().unwrap().to_owned();

    // Something new ends a wait at once.
    let started = std::time::Instant::now();
    let (got, second) = tokio::join!(run(tail(&["30s", "--after", &after])), async {
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
        say("two").await
    });
    assert_eq!(got["events"][0]["subject"], second.as_str());
    assert!(started.elapsed().as_secs() < 20);

    // An account has no feed, and is told what to use.
    let feed = p.run(&["feed"]).await;
    assert_eq!(feed.code, 2, "{}", feed.all());
    assert!(feed.stderr.contains("stafet tail"), "{}", feed.all());
}

#[tokio::test(flavor = "multi_thread")]
async fn json_is_one_document_keyed_by_what_it_holds() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let posted = p.run(&["--json", "post", "web", "hi"]).await.ok().json();
    assert!(posted["id"].as_str().unwrap().starts_with("msg_"));
    assert_eq!(posted["channel"], "web");
    let tasks = p.run(&["--json", "task", "list"]).await.ok().json();
    assert!(tasks["tasks"].is_array());
    let chans = p.run(&["--json", "channels"]).await.ok().json();
    assert_eq!(chans["channels"][0]["channel"], "web");
    let me = p.run(&["--json", "whoami"]).await.ok().json();
    assert_eq!(me["principal"], "user:admin");
    let none = p.run(&["--json", "task", "claim"]).await.ok().json();
    assert_eq!(none, serde_json::json!({ "task": null }));
}

#[tokio::test(flavor = "multi_thread")]
async fn serve_dev_needs_a_database_and_loopback() {
    let m = Machine::new();
    let o = m.run(&["serve", "--dev"]).await;
    assert_eq!(o.code, 2);
    assert!(
        o.stderr
            .starts_with("error: STAFET_DATABASE_URL is not set\n"),
        "{}",
        o.stderr
    );
    assert!(o.stderr.contains("scripts/db.sh start"));
    let m = m.with("STAFET_DATABASE_URL", &stafet_testkit::admin_url());
    let o = m.run(&["serve", "--dev", "--listen", "0.0.0.0:7171"]).await;
    assert_eq!(o.code, 2);
    assert!(
        o.stderr
            .starts_with("error: --dev listens on loopback only"),
        "{}",
        o.stderr
    );
    let ok = m.run(&["serve", "--check"]).await.ok();
    assert!(ok.stdout.contains("reachable"), "{}", ok.stdout);
    let bad = m
        .with("STAFET_DATABASE_URL", "postgres://nobody@127.0.0.1:9/x")
        .run(&["--json", "serve", "--check"])
        .await;
    assert_eq!(bad.code, 1);
    assert_eq!(bad.json()["ok"], false);
}

/// A coding agent in the cloud has a key in its environment and no login.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_applied_with_only_a_key_belongs_to_the_keys_account() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let dir = p.home.path().join("w");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("agent.yaml"),
        "name: agent:w\ncard: { description: x }\nrun: { command: [cat] }\n",
    )
    .unwrap();
    let key = p.home.path().join("key");
    let out = key.to_str().unwrap();
    p.run(&[
        "service-account",
        "create",
        "svc:lead",
        "--manager",
        "user:admin",
    ])
    .await
    .ok();
    p.run(&["api-key", "new", "svc:lead", "--name", "k", "--out", out])
        .await
        .ok();
    let cloud = Machine::new().with("STAFET_URL", &s.url).with(
        "STAFET_TOKEN",
        std::fs::read_to_string(&key).unwrap().trim(),
    );
    let a = cloud
        .run(&["--json", "agent", "apply", dir.to_str().unwrap()])
        .await;
    assert_eq!(a.code, 0, "{}", a.all());
    assert_eq!(a.json()["owner"], "svc:lead");
}
