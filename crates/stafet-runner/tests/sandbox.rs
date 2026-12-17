//! The macOS sandbox, really run through `sandbox-exec`. Each refusal is
//! checked beside a control: the same command, unsandboxed, succeeds.

#![cfg(target_os = "macos")]

mod common;

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    thread,
};

use common::*;
use serde_json::json;
use stafet_crypto::mldsa::SigningKey;
use stafet_runner::{
    Ended,
    config::Network,
    isolation::{Isolation, Places, Sandbox},
    supervisor::{Exit, Launch, Process},
};

struct Fixture {
    _root: tempfile::TempDir,
    places: Places,
    secret_file: PathBuf,
    allowed: u16,
    other: u16,
}

/// A listener that answers every connection with `ok`.
fn listener() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let mut b = [0u8; 1024];
            let _ = s.read(&mut b);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\ncontent-length: 2\r\n\r\nok");
        }
    });
    port
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let p = |s: &str| {
        let d = root.path().join(s);
        std::fs::create_dir_all(&d).unwrap();
        d
    };
    let (state, ws, pkg, home) = (p("state"), p("work"), p("package"), p("attempt/home"));
    let secret_file = state.join("runner.key");
    std::fs::write(&secret_file, "ml-dsa-65.seed.not-for-agents").unwrap();
    std::fs::write(pkg.join("AGENT.md"), "instructions").unwrap();
    let (allowed, other) = (listener(), listener());
    let places = Places {
        workspace: ws,
        package: Some(pkg),
        home,
        state_dir: state,
        ports: vec![allowed],
        name: "t".into(),
    };
    Fixture {
        _root: root,
        places,
        secret_file,
        allowed,
        other,
    }
}

/// Runs `script` with or without the sandbox; answers whether it exited 0.
async fn ok(f: &Fixture, sandboxed: bool, script: &str) -> bool {
    let env = BTreeMap::from([
        ("PATH".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into()),
        ("HOME".into(), f.places.home.display().to_string()),
    ]);
    let launch = Launch {
        argv: sh(script),
        env,
        cwd: f.places.workspace.clone(),
    };
    let launch = if sandboxed {
        Sandbox::new(Network::Board, vec![], vec![])
            .unwrap()
            .wrap(launch, &f.places)
            .unwrap()
    } else {
        launch
    };
    let mut p = Process::spawn(&launch, vec![], 4096).unwrap();
    let exit = p.wait().await;
    p.stop(std::time::Duration::from_millis(100)).await;
    exit == Exit::Code(0)
}

/// `script` fails in the sandbox and succeeds outside it.
async fn refused(f: &Fixture, script: &str) {
    assert!(ok(f, false, script).await, "control failed: {script}");
    assert!(!ok(f, true, script).await, "the sandbox allowed: {script}");
}

#[tokio::test]
async fn the_runners_state_and_key_are_out_of_reach() {
    let f = fixture();
    refused(&f, &format!("cat {}", f.secret_file.display())).await;
    refused(&f, &format!("ls {}", f.places.state_dir.display())).await;
    refused(
        &f,
        &format!("echo x > {}/planted", f.places.state_dir.display()),
    )
    .await;
}

#[tokio::test]
async fn the_users_home_is_out_of_reach() {
    let f = fixture();
    let home = std::env::var("HOME").unwrap();
    refused(&f, &format!("ls {home}")).await;
}

#[tokio::test]
async fn only_its_workspace_and_home_are_writable() {
    let f = fixture();
    assert!(
        ok(
            &f,
            true,
            "echo x > made && cat made && echo y > \"$HOME/h\""
        )
        .await
    );
    let pkg = f.places.package.as_ref().unwrap().display().to_string();
    assert!(
        ok(&f, true, &format!("cat {pkg}/AGENT.md")).await,
        "the package is readable"
    );
    refused(&f, &format!("echo x > {pkg}/AGENT.md")).await;
    let outside = f.places.home.parent().unwrap().display().to_string();
    refused(&f, &format!("echo x > {outside}/escaped")).await;
}

#[tokio::test]
async fn it_connects_only_to_the_ports_it_is_given() {
    let f = fixture();
    let get = |port: u16| format!("curl -sf -m 3 http://127.0.0.1:{port}/");
    assert!(ok(&f, true, &get(f.allowed)).await, "the allowed port");
    refused(&f, &get(f.other)).await;
    // Unix sockets too: the Docker socket or an SSH agent would be a way out.
    refused(&f, "python3 -c 'import socket; s=socket.socket(socket.AF_UNIX); s.connect(\"/var/run/mDNSResponder\")'").await;
}

#[tokio::test]
async fn it_cannot_list_other_processes() {
    let f = fixture();
    refused(&f, "ps -A -o pid= >/dev/null").await;
    refused(&f, "ps eww -p 1").await;
}

/// A whole attempt in the sandbox: it reaches the board through the relay
/// and its kept secret through the proxy, and nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attempt_reaches_its_board_and_proxy_and_nothing_else() {
    let key = SigningKey::generate().unwrap();
    let board = Board::start(&key).await;
    let (up_addr, cert, seen) = upstream::upstream();
    board.add_secret(
        "GH",
        upstream::SECRET,
        json!({"hosts": ["api.example.com"], "methods": ["GET"], "paths": ["/repos/acme"]}),
    );
    let dirs = Dirs::new();
    let cfg = dirs.config(
        &board.fake.url(),
        &format!("{FAST}isolation: {{ kind: sandbox, network: board }}\n"),
    );
    let mut p = stafet_runner::Parts::from_config(&cfg).unwrap();
    p.upstream =
        stafet_runner::upstream_client(&[cert], &[("api.example.com".into(), up_addr)]).unwrap();
    let rt = runner(cfg, key, p);

    let direct = board.fake.url();
    let script = format!(
        r#"set -e
        curl -sf -m 3 -H "Authorization: Bearer $STAFET_TOKEN" "$STAFET_URL/v1/tasks/$STAFET_TASK" >/dev/null && echo board-ok
        curl -sf -m 3 "$STAFET_PROXY_GH/api.example.com/repos/acme/echo"; echo
        if curl -sf -m 3 "{direct}/v1/tasks/$STAFET_TASK" >/dev/null; then echo direct-reached; fi
        if cat "$HOME/../../../state/runner.key" 2>/dev/null; then echo key-read; fi
        echo end"#
    );
    let cmd = sh(&script);
    let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
    board.push(
        task_json(&new_id(), 30, None),
        agent_json(&refs, json!([{"name": "GH"}])),
    );
    assert_eq!(run_one(&rt).await, Ended::Completed);
    let out = board.settled()[0].1["text"].as_str().unwrap().to_owned();
    assert!(out.contains("board-ok"), "{out}");
    assert!(out.contains("start [stafet:redacted] middle"), "{out}");
    assert!(!out.contains(upstream::SECRET), "{out}");
    assert!(!out.contains("direct-reached"), "{out}");
    assert!(!out.contains("key-read"), "{out}");
    assert!(out.ends_with("end\n"), "{out}");
    assert_eq!(seen.lock().unwrap().len(), 1);
    let uses = board.uses();
    assert_eq!(uses.len(), 1);
    assert_eq!(uses[0].1["uses"][0]["path"], "/repos/acme/echo");
}
