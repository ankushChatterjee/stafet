//! Tokens and secrets: never an argument, never in output (except the one
//! show of a new one), never in `ps`, never in a file others can read.
//! And one login refreshed by two processes at once stays signed in.

mod common;

use common::*;
use serde_json::Value;
use stafet_testkit::TestServer;

/// Runs a command and keeps everything it printed.
async fn run(seen: &mut Vec<String>, m: &Machine, args: &[&str], stdin: &str) -> Out {
    let o = m.run_in(args, stdin).await;
    seen.push(o.all());
    o
}

fn profile(m: &Machine) -> Value {
    let p = m.state().join("profiles/default.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn no_token_or_secret_shows_anywhere() {
    let s = server_with_keys().await;
    let p = admin(&s).await;
    let agent = agent_machine(&p, &s, "echo").await;
    let mut outputs = vec![];

    // A value is never an argument: an extra word is refused, not stored.
    const VALUE: &str = "hunter2-very-secret-value";
    let o = run(
        &mut outputs,
        &p,
        &["secrets", "set", "DEMO", VALUE, "--owner", "team:demo"],
        "",
    )
    .await;
    assert_eq!(o.code, 2, "{}", o.all());
    run(
        &mut outputs,
        &p,
        &[
            "secrets",
            "set",
            "DEMO",
            "--owner",
            "team:demo",
            "--from",
            "-",
        ],
        VALUE,
    )
    .await
    .ok();
    let listed = run(&mut outputs, &p, &["--json", "secrets", "list"], "")
        .await
        .ok();
    assert_eq!(listed.json()["secrets"][0]["name"], "DEMO");
    run(&mut outputs, &p, &["secrets", "audit", "DEMO"], "")
        .await
        .ok();

    let id = id_of(
        &run(
            &mut outputs,
            &p,
            &[
                "--json",
                "task",
                "new",
                "demo",
                "x",
                "--for",
                "agent:demo/echo",
            ],
            "",
        )
        .await
        .ok(),
    );
    let claimed = run(&mut outputs, &agent, &["--json", "task", "claim"], "")
        .await
        .ok()
        .json();
    assert!(claimed.get("token").is_none(), "{claimed}");
    // A running command's arguments, as `ps` shows them.
    let mut tail = agent.command(&["tail", "demo"]).spawn().unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let ps = std::process::Command::new("ps")
        .args(["-ww", "-o", "args=", "-p", &tail.id().to_string()])
        .output()
        .unwrap();
    let _ = tail.kill();
    let _ = tail.wait();
    outputs.push(String::from_utf8_lossy(&ps.stdout).into_owned());
    assert!(String::from_utf8_lossy(&ps.stdout).contains("tail demo"));
    run(&mut outputs, &agent, &["--json", "whoami"], "")
        .await
        .ok();
    run(&mut outputs, &agent, &["task", "done", &id, "ok"], "")
        .await
        .ok();
    run(&mut outputs, &p, &["--json", "task", "show", &id], "")
        .await
        .ok();
    run(&mut outputs, &p, &["whoami"], "").await.ok();
    run(
        &mut outputs,
        &p,
        &["--json", "agent", "show", "agent:demo/echo"],
        "",
    )
    .await
    .ok();

    let claim_token = {
        // The claim is gone now; claim again to read a live attempt token.
        let id2 = id_of(
            &p.run(&[
                "--json",
                "task",
                "new",
                "demo",
                "y",
                "--for",
                "agent:demo/echo",
            ])
            .await
            .ok(),
        );
        run(&mut outputs, &agent, &["task", "claim"], "").await.ok();
        let f = agent.state().join(format!("claims/{id2}.json"));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        v["token"].as_str().unwrap().to_owned()
    };
    let pr = profile(&p);
    let secrets = [
        VALUE,
        &claim_token,
        pr["access_token"].as_str().unwrap(),
        pr["refresh_token"].as_str().unwrap(),
        agent
            .env
            .iter()
            .find(|(k, _)| k == "STAFET_TOKEN")
            .unwrap()
            .1
            .as_str(),
    ];
    for out in &outputs {
        for s in secrets {
            assert!(!out.contains(s), "a token or secret was shown:\n{out}");
        }
    }
    assert_eq!(loose_files(&p.state()), Vec::<String>::new());
    assert_eq!(loose_files(&agent.state()), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_token_is_shown_once_and_says_so() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let o = p.run(&["invite", "user:grace", "--ttl", "1h"]).await.ok();
    assert!(
        o.stdout
            .starts_with("invite for user:grace, good for 1h, shown once:\n\n    stf_"),
        "{}",
        o.stdout
    );
    let invite = o.stdout.lines().nth(2).unwrap().trim().to_owned();

    // The invitee passes it in a file, never as an argument.
    let grace = Machine::new();
    let f = grace.home.path().join("invite");
    std::fs::write(&f, &invite).unwrap();
    let li = grace
        .run(&["--url", &s.url, "login", "--invite", f.to_str().unwrap()])
        .await
        .ok();
    assert!(li.stdout.contains("signed in  user:grace"), "{}", li.stdout);
    assert!(!li.all().contains(&invite));
    let again = Machine::new()
        .run_in(&["--url", &s.url, "login", "--invite", "-"], &invite)
        .await;
    assert_eq!(again.code, 1, "an invite works once: {}", again.all());
}

#[test]
fn no_option_takes_a_token_or_secret() {
    let help = |args: &[&str]| {
        let o = std::process::Command::new(BIN)
            .args(args)
            .arg("--help")
            .output()
            .unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned()
    };
    let top = help(&[]);
    let mut pages = vec![top.clone()];
    for group in [
        "task",
        "agent",
        "runner",
        "secrets",
        "api-key",
        "hook",
        "subscription",
        "trust",
    ] {
        let g = help(&[group]);
        for line in g
            .lines()
            .skip_while(|l| !l.starts_with("Commands:"))
            .skip(1)
        {
            let Some(sub) = line.split_whitespace().next() else {
                break;
            };
            pages.push(help(&[group, sub]));
        }
        pages.push(g);
    }
    for c in ["login", "post", "reply", "invite", "grant", "serve", "tail"] {
        pages.push(help(&[c]));
    }
    for page in &pages {
        for bad in ["--token", "--secret", "--password", "--value", "--api-key"] {
            assert!(!page.contains(bad), "{bad} in:\n{page}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_processes_refreshing_one_login_stay_signed_in() {
    let s = TestServer::start().await;
    let p = admin(&s).await;
    let path = p.state().join("profiles/default.json");
    for round in 0..4 {
        // Make the stored access token look spent, so each process refreshes.
        let mut pr = profile(&p);
        pr["access_expires_at"] = 0.into();
        std::fs::write(&path, serde_json::to_vec(&pr).unwrap()).unwrap();
        let before = pr["refresh_token"].clone();
        let runs: Vec<_> = (0..3)
            .map(|_| {
                let m = Machine {
                    home: tempfile::tempdir().unwrap(),
                    env: p.env.clone(),
                };
                tokio::spawn(async move { m.run(&["whoami"]).await })
            })
            .collect();
        for r in runs {
            let o = r.await.unwrap();
            assert_eq!(o.code, 0, "round {round}: {}", o.all());
        }
        let after = profile(&p);
        assert_ne!(after["refresh_token"], before, "round {round}: it rotated");
    }
    p.run(&["whoami"]).await.ok();
}
