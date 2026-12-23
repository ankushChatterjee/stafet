//! The sandbox, really run: `sandbox-exec` on macOS, `bwrap` on Linux. Each
//! refusal is checked beside a control: the same command, unsandboxed,
//! succeeds.

#![cfg(any(target_os = "macos", target_os = "linux"))]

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
    fixture_in(tempfile::tempdir().unwrap())
}

fn fixture_in(root: tempfile::TempDir) -> Fixture {
    let p = |s: &str| {
        let d = root.path().join(s);
        std::fs::create_dir_all(&d).unwrap();
        d
    };
    let (state, ws, pkg, home) = (p("state"), p("work"), p("package"), p("attempt/home"));
    let secret_file = state.join("canary");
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

/// This crate's example of the program that is first in a Linux sandbox;
/// cargo builds it beside the tests.
fn enter() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    let found = me.ancestors().map(|d| d.join("examples/enter"));
    found.into_iter().find(|p| p.exists()).unwrap()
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
    let sandbox = Sandbox::new(Network::Board, vec![], vec![], enter()).unwrap();
    let _ = std::fs::remove_dir_all(f.places.home.with_file_name("ports"));
    let _bridge = sandbox.connect(&f.places).unwrap();
    let launch = if sandboxed {
        sandbox.wrap(launch, &f.places).unwrap()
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
async fn the_runners_state_is_out_of_reach() {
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

/// Other programs, and other runners, leave files in the temporary folders.
#[tokio::test]
async fn temporary_files_and_other_attempts_are_out_of_reach() {
    let f = fixture();
    let other = tempfile::NamedTempFile::new().unwrap();
    let shared = tempfile::NamedTempFile::new_in("/tmp").unwrap();
    let next = f.places.home.ancestors().nth(2).unwrap().join("next/work");
    std::fs::create_dir_all(&next).unwrap();
    std::fs::write(next.join("notes"), "x").unwrap();
    for p in [other.path(), shared.path(), &next.join("notes")] {
        refused(&f, &format!("cat {}", p.display())).await;
    }
}

/// A runner's folders are under the user's home by default, and in a
/// temporary folder in tests. Both are closed, and git works in both.
#[tokio::test]
async fn git_works_inside_a_folder_that_is_closed() {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let under_home = tempfile::Builder::new()
        .prefix(".stafet-test-")
        .tempdir_in(&home);
    for f in [fixture(), fixture_in(under_home.unwrap())] {
        let script = "git init -q x && cd x && echo a > f && git add f \
             && git -c user.name=a -c user.email=a@b.test commit -qm m && git log --oneline";
        assert!(ok(&f, true, script).await, "{}", f.places.home.display());
        // What is above is there, and does not show what else it holds.
        let above = f.places.home.ancestors().nth(2).unwrap();
        std::fs::write(above.join("neighbour"), "x").unwrap();
        refused(&f, &format!("ls {} | grep neighbour", above.display())).await;
    }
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
    // On Linux the write may succeed in the sandbox's own empty /tmp.
    let outside = f.places.home.with_file_name("escaped");
    let script = format!("echo x > {}", outside.display());
    ok(&f, true, &script).await;
    assert!(!outside.exists());
    assert!(ok(&f, false, &script).await && outside.exists());
}

#[tokio::test]
async fn it_connects_only_to_the_ports_it_is_given() {
    let f = fixture();
    let get = |port: u16| format!("curl -sf -m 3 http://127.0.0.1:{port}/");
    assert!(ok(&f, true, &get(f.allowed)).await, "the allowed port");
    refused(&f, &get(f.other)).await;
    // Unix sockets too: the Docker socket or an SSH agent would be a way out.
    let there = if cfg!(target_os = "macos") {
        "/var/run/mDNSResponder"
    } else {
        "/run/dbus/system_bus_socket"
    };
    refused(
        &f,
        &format!(
            "python3 -c 'import socket; s=socket.socket(socket.AF_UNIX); s.connect(\"{there}\")'"
        ),
    )
    .await;
}

#[tokio::test]
async fn it_cannot_list_other_processes() {
    let f = fixture();
    if cfg!(target_os = "macos") {
        refused(&f, "ps -A -o pid= >/dev/null").await;
        refused(&f, "ps eww -p 1").await;
    }
    refused(&f, &format!("ps -p {}", std::process::id())).await;
}

/// `TERM` reaches the agent, which has its grace to tidy up in.
#[tokio::test]
async fn an_agent_may_tidy_up_when_it_is_stopped() {
    let f = fixture();
    let sandbox = Sandbox::new(Network::Board, vec![], vec![], enter()).unwrap();
    let _bridge = sandbox.connect(&f.places).unwrap();
    let script =
        "trap 'sleep 0.3; echo tidy > tidied; exit 3' TERM; echo up; while :; do sleep 0.05; done";
    let launch = Launch {
        argv: sh(script),
        env: BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        cwd: f.places.workspace.clone(),
    };
    let launch = sandbox.wrap(launch, &f.places).unwrap();
    let mut p = Process::spawn(&launch, vec![], 4096).unwrap();
    let up = std::time::Instant::now();
    while p.output.stdout().is_empty() {
        assert!(up.elapsed().as_secs() < 10, "{}", p.output.stderr());
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let exit = p.stop(std::time::Duration::from_secs(5)).await;
    assert_eq!(exit, Exit::Code(3), "{}", p.output.stderr());
    assert!(f.places.workspace.join("tidied").exists());
}

/// A whole attempt in the sandbox: it reaches the board through the relay
/// and its kept secret through the proxy, and nothing else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attempt_reaches_its_board_and_proxy_and_nothing_else() {
    let board = Board::start().await;
    let (up_addr, cert, seen) = upstream::upstream();
    let dirs = Dirs::new();
    let cred = dirs.credential(
        "GH",
        upstream::SECRET,
        "    hosts: [api.example.com]\n    methods: [GET]\n    paths: [/repos/acme]\n",
    );
    let cfg = dirs.config(&format!(
        "{FAST}isolation: {{ kind: sandbox, network: board }}\nstafet_bin: {}\ncredentials:\n{cred}",
        enter().display()
    ));
    let mut p = stafet_runner::Parts::from_config(&cfg).unwrap();
    p.upstream =
        stafet_runner::upstream_client(&[cert], &[("api.example.com".into(), up_addr)]).unwrap();
    let rt = runner(&board, cfg, p);

    let direct = board.fake.url();
    let script = format!(
        r#"set -e
        curl -sf -m 3 -H "Authorization: Bearer $STAFET_TOKEN" "$STAFET_URL/v1/tasks/$STAFET_TASK" >/dev/null && echo board-ok
        curl -sf -m 3 "$STAFET_PROXY_GH/api.example.com/repos/acme/echo"; echo
        if curl -sf -m 3 "{direct}/v1/tasks/$STAFET_TASK" >/dev/null; then echo direct-reached; fi
        if cat "$HOME/../../../state/canary" 2>/dev/null; then echo key-read; fi
        echo end"#
    );
    let cmd = sh(&script);
    let refs: Vec<&str> = cmd.iter().map(String::as_str).collect();
    board.push(
        task_json(&new_id(), 30, None),
        agent_json(&refs, json!(["GH"])),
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
    assert_eq!(uses[0]["path"], "/repos/acme/echo");
}
