//! The first true end to end: `stafet serve --dev`, `stafet runner init`
//! and `stafet runner start` as processes, and scripted agents from
//! `examples/`. A task posted for an agent completes with nobody's help.
//! On macOS, one more uses a kept secret through the runner's proxy, from
//! inside the sandbox, against a local HTTPS server.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::{Child, Stdio},
    sync::Arc,
    thread,
    time::Duration,
};

use common::*;
use stafet_testkit::TestDb;

/// A process that is stopped with Ctrl-C when the test ends.
struct Proc(Child);

impl Drop for Proc {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-INT", &self.0.id().to_string()])
            .status();
        for _ in 0..100 {
            if let Ok(Some(_)) = self.0.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(100));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts `args` and waits for its first line on stdout, which says it is
/// up. Its stderr goes to `log` in the state folder.
async fn start(m: &Machine, args: &[&str], log: &str) -> (Proc, String) {
    let err = std::fs::File::create(m.home.path().join(log)).unwrap();
    let mut child = m
        .command(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(err)
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let first = tokio::time::timeout(
        Duration::from_secs(60),
        tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            let mut out = BufReader::new(out);
            out.read_line(&mut line).unwrap();
            // It prints more: a closed pipe would end it at the next line.
            thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
            line
        }),
    )
    .await
    .expect("it starts within a minute")
    .unwrap();
    let log = std::fs::read_to_string(m.home.path().join(log)).unwrap_or_default();
    assert!(!first.is_empty(), "{args:?} printed nothing: {log}");
    (Proc(child), first)
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A dev server on its own database, with the machine signed in to it.
async fn dev_server() -> (TestDb, Machine, Proc) {
    let db = TestDb::new().await;
    let m = Machine::new()
        .with("STAFET_DATABASE_URL", db.url())
        .with("STAFET_LOG", "info");
    let listen = format!("127.0.0.1:{}", free_port());
    let (p, first) = start(&m, &["serve", "--dev", "--listen", &listen], "serve.log").await;
    assert_eq!(first.trim(), format!("serving    http://{listen}"));
    (db, m, p)
}

async fn server_addr(m: &Machine) -> String {
    let me = m.run(&["whoami"]).await.ok();
    let url = me.stdout.split("http://").nth(1).expect("the server's URL");
    url.lines().next().unwrap().trim().to_owned()
}

async fn whoami(m: &Machine) -> String {
    let me = m.run(&["--json", "whoami"]).await.ok().json();
    me["principal"].as_str().unwrap().to_owned()
}

/// The team, the agents, and a runner folder for them; the runner runs as
/// the signed-in account, which owns the examples' agents.
async fn set_up(m: &Machine, agents: &[&str], runner: &str, iso: &str) -> std::path::PathBuf {
    let me = m.run(&["--json", "whoami"]).await.ok().json();
    let me = me["principal"].as_str().unwrap().to_owned();
    m.run(&["team", "demo", "--member", &me]).await.ok();
    let mut enroll = vec!["runner", "init", runner, "--isolation", iso];
    let names: Vec<String> = agents.iter().map(|a| format!("agent:demo/{a}")).collect();
    for (a, n) in agents.iter().zip(&names) {
        let dir = examples().join(a);
        m.run(&["agent", "apply", dir.to_str().unwrap()]).await.ok();
        enroll.extend(["--agent", n]);
    }
    m.run(&enroll).await.ok();
    m.state().join("runners").join(runner).join("runner.yaml")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_for_a_scripted_agent_completes_with_nobody_helping() {
    let (_db, m, _server) = dev_server().await;
    set_up(&m, &["echo", "reviewer"], "laptop", "none").await;
    let (_runner, first) = start(&m, &["runner", "start", "laptop"], "runner.log").await;
    assert_eq!(first.trim(), format!("running  {}", whoami(&m).await));

    let echo = id_of(
        &m.run(&[
            "--json",
            "task",
            "new",
            "demo",
            "say hello",
            "--for",
            "agent:demo/echo",
        ])
        .await
        .ok(),
    );
    let review = id_of(
        &m.run(&[
            "--json",
            "task",
            "new",
            "demo",
            "the login change",
            "--for",
            "agent:demo/reviewer",
        ])
        .await
        .ok(),
    );
    let unclear = id_of(
        &m.run(&[
            "--json",
            "task",
            "new",
            "demo",
            "the unclear one",
            "--for",
            "agent:demo/reviewer",
        ])
        .await
        .ok(),
    );

    let done = m
        .run(&["--json", "task", "wait", &echo, "--timeout", "60s"])
        .await;
    assert_eq!(done.code, 0, "{}", done.all());
    // The result is the agent's standard output as it was, newline and all.
    assert_eq!(done.json()["outcome"]["text"], "echo: say hello\n");
    assert_eq!(done.json()["holder"], serde_json::Value::Null);

    let r = m
        .run(&["--json", "task", "wait", &review, "--timeout", "60s"])
        .await;
    assert_eq!(r.code, 0, "{}", r.all());
    // The agent replied in the thread with `stafet reply`, as its attempt.
    let thread = m.run(&["--json", "read", &review]).await.ok().json();
    let reply = &thread["messages"][1];
    assert_eq!(reply["author"], "agent:demo/reviewer");
    assert!(
        reply["via"].as_str().is_some_and(|v| v.starts_with("ses_")),
        "the reply names the session: {reply}"
    );
    assert_eq!(reply["text"], "looked at it: the login change");

    // An agent may settle its own task: this one asks a question instead.
    for _ in 0..60 {
        let t = m
            .run(&["--json", "task", "show", &unclear])
            .await
            .ok()
            .json();
        if t["state"] == "blocked" {
            assert_eq!(t["hold"]["text"], "which change do you mean?");
            return;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    panic!("the unclear task was never blocked");
}

/// A machine set up once with a pattern serves agents registered later.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_set_up_by_pattern_serves_agents_registered_later() {
    let (_db, m, _server) = dev_server().await;
    let me = whoami(&m).await;
    m.run(&["team", "demo", "--member", &me]).await.ok();
    m.run(&["runner", "init", "box", "--agent", "agent:demo/*"])
        .await
        .ok();
    let (_runner, _) = start(&m, &["runner", "start", "box"], "runner.log").await;

    for name in ["one", "two"] {
        let dir = m.home.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        let yaml = format!(
            "name: agent:demo/{name}\ncard: {{ description: Says its name. }}\n\
             run: {{ command: [echo, {name}] }}\n"
        );
        std::fs::write(dir.join("agent.yaml"), yaml).unwrap();
        m.run(&["agent", "apply", dir.to_str().unwrap()]).await.ok();
        let agent = format!("agent:demo/{name}");
        let new = ["--json", "task", "new", "demo", "speak", "--for", &agent];
        let task = id_of(&m.run(&new).await.ok());
        let done = m
            .run(&["--json", "task", "wait", &task, "--timeout", "30s"])
            .await;
        assert_eq!(done.code, 0, "{}", done.all());
        assert_eq!(done.json()["outcome"]["text"], format!("{name}\n"));
    }
    let list = m.run(&["session", "list"]).await;
    assert!(list.ok().stdout.contains("agent:demo/* (2 now)"));
}

const VALUE: &str = "demo-api-credential-7f3a";

fn signal(p: &Proc, name: &str) {
    let sent = std::process::Command::new("kill")
        .args([name, &p.0.id().to_string()])
        .status()
        .unwrap();
    assert!(sent.success());
}

async fn exit_code(p: &mut Proc, within: Duration) -> Option<i32> {
    let end = tokio::time::Instant::now() + within;
    loop {
        if let Some(s) = p.0.try_wait().unwrap() {
            return s.code();
        }
        assert!(tokio::time::Instant::now() < end, "it is still running");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A runner in the middle of a task whose agent works for `secs`.
async fn busy_runner(m: &Machine, secs: u32) -> (Proc, String) {
    let dir = m.home.path().join("slow");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(
        dir.join("agent.yaml"),
        format!(
            "name: agent:demo/slow\ncard: {{ description: Takes its time. }}\n\
             run: {{ command: [sh, -c, \"sleep {secs}; echo finished\"] }}\n"
        ),
    )
    .unwrap();
    m.run(&["agent", "apply", dir.to_str().unwrap()]).await.ok();
    m.run(&["runner", "init", "box", "--agent", "agent:demo/slow"])
        .await
        .ok();
    let (runner, _) = start(m, &["runner", "start", "box"], "runner.log").await;
    let new = [
        "--json",
        "task",
        "new",
        "demo",
        "work",
        "--for",
        "agent:demo/slow",
    ];
    let task = id_of(&m.run(&new).await);
    for _ in 0..200 {
        let t = m.run(&["--json", "task", "show", &task]).await.ok().json();
        if t.to_string().contains("\"claimed\"") {
            return (runner, task);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("nobody claimed {task}");
}

/// SIGTERM is how systemd, Docker and a plain `kill` stop a program.
#[tokio::test(flavor = "multi_thread")]
async fn a_runner_told_to_terminate_finishes_its_task_and_ends_its_session() {
    let (_db, m, _server) = dev_server().await;
    let (mut runner, task) = busy_runner(&m, 3).await;
    signal(&runner, "-TERM");
    assert_eq!(
        exit_code(&mut runner, Duration::from_secs(20)).await,
        Some(0)
    );
    let done = m.run(&["task", "wait", &task, "--timeout", "1s"]).await;
    assert_eq!(done.code, 0, "{}", done.all());
    let left = m.run(&["session", "list"]).await;
    assert!(left.all().contains("no sessions"), "{}", left.all());
}

/// A request whose body is still arriving is answered, not cut off.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_told_to_terminate_answers_the_request_it_is_reading() {
    let (_db, m, mut server) = dev_server().await;
    let addr = server_addr(&m).await;
    let mut c = std::net::TcpStream::connect(&addr).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let body = r#"{"grant_type":"nothing"}"#;
    write!(
        c,
        "POST /v1/auth/token HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\n\
         content-length: {}\r\n\r\n{}",
        body.len(),
        &body[..5]
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    signal(&server, "-TERM");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let mut answer = String::new();
    let sent = c.write_all(&body.as_bytes()[5..]);
    let read = c.read_to_string(&mut answer);
    assert!(
        answer.starts_with("HTTP/1.1 4"),
        "{sent:?} {read:?} {answer}"
    );
    assert_eq!(
        exit_code(&mut server, Duration::from_secs(20)).await,
        Some(0)
    );
}

/// Nothing but `serve` runs: an open task is offered by its label.
#[tokio::test(flavor = "multi_thread")]
async fn serve_routes_open_tasks_by_itself() {
    let (_db, m, _server) = dev_server().await;
    for kind in ["api", "docs"] {
        let dir = m.home.path().join(kind);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("agent.yaml"),
            format!(
                "name: agent:shop/{kind}\ncard: {{ description: writes }}\n\
                 wants: [{{ labels: {{ area: {kind} }} }}]\nrun: {{ command: [cat] }}\n"
            ),
        )
        .unwrap();
        m.run(&["agent", "apply", dir.to_str().unwrap()]).await.ok();
    }
    // Whoever posts learns the label from the list.
    let list = m.run(&["agent", "list"]).await.ok().stdout;
    let api = list.lines().find(|l| l.contains("agent:shop/api")).unwrap();
    assert!(api.contains("wants area=api"), "{list}");
    m.run(&["task", "new", "shop", "page the orders", "-l", "area=api"])
        .await
        .ok();
    let offers = async |who: &str| {
        let f = m.run(&["--json", "feed", who]).await.ok().json();
        f["items"].as_array().unwrap().len()
    };
    let by = std::time::Instant::now() + Duration::from_secs(15);
    while offers("agent:shop/api").await == 0 {
        assert!(std::time::Instant::now() < by, "nobody was offered it");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(offers("agent:shop/docs").await, 0, "not its kind of work");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_told_to_terminate_stops_as_with_ctrl_c() {
    let (_db, m, _server) = dev_server().await;
    let addr = server_addr(&m).await;
    let key = m.home.path().join("ranker.key");
    m.run(&[
        "api-key",
        "new",
        "agent:ranker",
        "--name",
        "h",
        "--out",
        key.to_str().unwrap(),
    ])
    .await
    .ok();
    let cfg = m.home.path().join("helper.yaml");
    std::fs::write(
        &cfg,
        format!(
            "url: http://{addr}\nranker: {{ credential: {{ file: {} }}, scorer: rules }}\n",
            key.display()
        ),
    )
    .unwrap();
    let args = ["helper", "start", "--config", cfg.to_str().unwrap()];
    let (mut helper, first) = start(&m, &args, "helper.log").await;
    assert_eq!(first.trim(), "helper  running");
    tokio::time::sleep(Duration::from_secs(1)).await;
    signal(&helper, "-TERM");
    assert_eq!(
        exit_code(&mut helper, Duration::from_secs(10)).await,
        Some(0)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_signal_stops_a_runner_at_once() {
    let (_db, m, _server) = dev_server().await;
    let (mut runner, _) = busy_runner(&m, 15).await;
    signal(&runner, "-TERM");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        runner.0.try_wait().unwrap().is_none(),
        "it waits for its task"
    );
    signal(&runner, "-TERM");
    assert_eq!(
        exit_code(&mut runner, Duration::from_secs(3)).await,
        Some(130)
    );
}

/// An HTTPS server for `api.example.test` that says whether the request
/// carried the credential, without echoing it.
fn upstream() -> (u16, String) {
    let c = rcgen::generate_simple_self_signed(vec!["api.example.test".into()]).unwrap();
    let pem = c.cert.pem();
    let key = rustls::pki_types::PrivateKeyDer::try_from(c.signing_key.serialize_der()).unwrap();
    let config =
        Arc::new(stafet_crypto::tls::hooks_server_config(vec![c.cert.der().clone()], key).unwrap());
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    thread::spawn(move || {
        for sock in l.incoming().flatten() {
            let config = config.clone();
            thread::spawn(move || {
                let conn = rustls::ServerConnection::new(config).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, sock);
                let mut head = vec![];
                let mut b = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") && tls.read(&mut b).unwrap_or(0) == 1 {
                    head.push(b[0]);
                }
                let head = String::from_utf8_lossy(&head).to_lowercase();
                let ok = head.contains(&format!("authorization: bearer {}", VALUE.to_lowercase()));
                let body = if ok {
                    "credential ok"
                } else {
                    "credential missing"
                };
                let status = if ok { "200 OK" } else { "401 Unauthorized" };
                let _ = write!(
                    tls,
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tls.flush();
            });
        }
    });
    (port, pem)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_credential_is_used_through_the_proxy_from_the_sandbox() {
    let (_db, m, _server) = dev_server().await;
    let config = set_up(&m, &["fetcher"], "sandboxed", "sandbox").await;
    let (port, pem) = upstream();
    let ca = m.home.path().join("upstream-ca.pem");
    std::fs::write(&ca, pem).unwrap();
    let mut yaml = std::fs::read_to_string(&config).unwrap();
    yaml.push_str(&format!(
        "proxy: {{ ca_files: [{}], resolve: {{ api.example.test: \"127.0.0.1:{port}\" }} }}\n",
        ca.display()
    ));
    std::fs::write(&config, yaml).unwrap();

    // The value is in the runner's config, as a file; the board never has it.
    let value = m.home.path().join("demo-api-value");
    std::fs::write(&value, VALUE).unwrap();
    let mut yaml = std::fs::read_to_string(&config).unwrap();
    yaml.push_str(&format!(
        "credentials:\n  DEMO_API:\n    source: {{ file: {} }}\n    hosts: [api.example.test]\n    methods: [GET]\n",
        value.display()
    ));
    std::fs::write(&config, yaml).unwrap();
    let (_runner, _) = start(&m, &["runner", "start", "sandboxed"], "runner.log").await;
    let id = id_of(
        &m.run(&[
            "--json",
            "task",
            "new",
            "demo",
            "fetch the status",
            "--for",
            "agent:demo/fetcher",
        ])
        .await
        .ok(),
    );
    let w = m
        .run(&["--json", "task", "wait", &id, "--timeout", "60s"])
        .await;
    let log = std::fs::read_to_string(m.home.path().join("runner.log")).unwrap_or_default();
    assert_eq!(w.code, 0, "{}\nrunner: {log}", w.all());
    assert_eq!(w.json()["outcome"]["text"], "credential ok");
    // The agent saw a proxy's address, never the value.

    // The runner reports its batch when the attempt ends; read the audit.
    let mut uses = serde_json::Value::Null;
    for _ in 0..40 {
        uses = m
            .run(&["--json", "resource", "uses", "--name", "DEMO_API"])
            .await
            .ok()
            .json();
        if !uses["uses"].as_array().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let e = &uses["uses"][0];
    assert_eq!(e["allowed"], true, "{uses}");
    assert_eq!(e["agent"], "agent:demo/fetcher");
    assert_eq!(e["host"], "api.example.test");
    assert_eq!(e["path"], "/status");
    assert!(!uses.to_string().contains(VALUE));
    let thread = m.run(&["--json", "read", &id]).await.ok();
    assert!(!thread.stdout.contains(VALUE) && !w.stdout.contains(VALUE));
}
