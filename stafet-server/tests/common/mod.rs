//! Helpers the task tests share: a server with short clocks, agents put in
//! the directory, and tasks made, claimed and acted on over HTTP.
#![allow(dead_code)]

use std::time::Duration;

use serde_json::{Value, json};
use stafet_kernel::Config;
use stafet_proto::{Principal, Verb};
use stafet_server::tasks::{Settings, Tasks};
use stafet_testkit::{Resp, TestCaller, TestServer};

/// The server's features, with tasks on a lease of `lease_secs`.
pub fn features(lease_secs: u64) -> Vec<Box<dyn stafet_kernel::Feature>> {
    let mut f = stafet_server::features();
    for x in f.iter_mut() {
        if x.name() == "tasks" {
            *x = Box::new(Tasks::new(Settings { lease_secs }));
        }
    }
    f
}

/// Sweeps every 100 ms, so a clock fires soon after it is due.
pub fn quick(c: &mut Config) {
    c.sweep_every = Duration::from_millis(100);
    c.poll_every = Duration::from_millis(50);
}

pub async fn server(lease_secs: u64) -> TestServer {
    TestServer::start_custom(features(lease_secs), quick).await
}

/// Registers `name` with `takes_from`, owned by `user:admin`, as an admin.
pub async fn agent(s: &TestServer, name: &str, takes_from: &[&str], concurrent: u32) -> Resp {
    agent_with(
        s,
        name,
        json!({
            "owner": "user:admin",
            "card": {"description": format!("{name} fixes things")},
            "takes_from": takes_from,
            "limits": {"concurrent": concurrent},
        }),
    )
    .await
}

/// Registers `name` owned by `owner`, a person with no grants of their own
/// unless the test gives them: the agent acts with that person's rights.
pub async fn agent_of(
    s: &TestServer,
    name: &str,
    owner: &str,
    takes_from: &[&str],
    concurrent: u32,
) -> Resp {
    agent_with(
        s,
        name,
        json!({
            "owner": owner,
            "card": {"description": format!("{name} fixes things")},
            "takes_from": takes_from,
            "limits": {"concurrent": concurrent},
        }),
    )
    .await
}

/// Applies `decl` as its owner, which must be an account.
pub async fn agent_with(s: &TestServer, name: &str, decl: Value) -> Resp {
    let owner = decl["owner"].as_str().unwrap_or("user:admin").to_owned();
    let by = if owner == "user:admin" || owner.starts_with("svc:") {
        s.admin().await
    } else {
        s.caller(&owner).await
    };
    let r = by.put(&format!("/agents/{name}"), &decl).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r
}

/// A user who manages `channel` and may instruct every agent it names.
pub async fn poster(s: &TestServer, who: &str, channel: &str) -> TestCaller {
    for all in ["", "/*"] {
        s.grant(who, Verb::Manage, &format!("channel:{channel}{all}"))
            .await;
    }
    s.caller(who).await
}

/// Opens a session for `who`, for `agents`, and answers
/// its id.
pub async fn open_session(who: &TestCaller, agents: &[&str]) -> String {
    let r = who
        .post(
            "/sessions",
            &json!({"agents": agents, "slots": 1, "labels": {"host": "test"}}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

pub async fn create(c: &TestCaller, channel: &str, assignee: &str) -> String {
    let r = c
        .post(
            "/tasks",
            &json!({"channel": channel, "text": "fix the build", "for": assignee}),
        )
        .await;
    assert_eq!(r.status, 201, "{:?}", r.body);
    r.body["id"].as_str().unwrap().to_owned()
}

/// Claims for `who` (its own token) and answers the task and a caller
/// holding the attempt token, or `None`.
pub async fn claim(s: &TestServer, who: &TestCaller, body: Value) -> Option<(Value, TestCaller)> {
    let r = who.post("/tasks/claim", &body).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    if r.body["task"].is_null() {
        return None;
    }
    let agent: Principal = r.body["task"]["holder"]["agent"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let token = r.body["token"].as_str().unwrap().to_owned();
    Some((r.body["task"].clone(), s.caller_with_token(agent, token)))
}

pub async fn act(c: &TestCaller, id: &str, action: &str, body: Value) -> Resp {
    c.post(&format!("/tasks/{id}/{action}"), &body).await
}

pub async fn task(c: &TestCaller, id: &str) -> Value {
    let r = c.get(&format!("/tasks/{id}")).await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body
}

/// Polls `id` until `done` holds, for up to `secs`.
pub async fn until(c: &TestCaller, id: &str, secs: u64, done: impl Fn(&Value) -> bool) -> Value {
    let end = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let t = task(c, id).await;
        if done(&t) {
            return t;
        }
        assert!(
            tokio::time::Instant::now() < end,
            "timed out; task is {t:#}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The kinds of `task.*` events about `id`, in order.
pub async fn kinds(c: &TestCaller, id: &str) -> Vec<String> {
    let r = c.events("cursor=0&limit=1000").await;
    r.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["subject"] == id && e["kind"].as_str().unwrap().starts_with("task."))
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect()
}

/// A second copy of the server on the same database, on a runtime of its
/// own, so it can be killed: dropping the runtime drops every request,
/// transaction and sweep it had in flight, as a crashed process would.
pub struct Copy {
    pub url: String,
    kill: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Copy {
    pub fn start(db_url: &str, lease_secs: u64) -> Copy {
        let (url_tx, url_rx) = std::sync::mpsc::channel();
        let (kill, killed) = tokio::sync::oneshot::channel::<()>();
        let db_url = db_url.to_owned();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("runtime");
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind");
                let addr = listener.local_addr().expect("addr");
                let mut config = Config::new(db_url);
                config.listen = addr;
                config.pool_size = 10;
                config.bootstrap_file =
                    std::env::temp_dir().join(format!("stafet-copy-{}.invite", addr.port()));
                quick(&mut config);
                let app = stafet_kernel::App::start(config, features(lease_secs))
                    .await
                    .expect("start the second copy");
                url_tx.send(format!("http://{addr}")).expect("send url");
                tokio::spawn(app.serve(listener));
                let _ = killed.await;
            });
            rt.shutdown_background();
        });
        let url = url_rx.recv().expect("the copy's url");
        Copy {
            url,
            kill: Some(kill),
            thread: Some(thread),
        }
    }

    /// Ends the copy at once, mid-whatever.
    pub fn kill(&mut self) {
        if let Some(k) = self.kill.take() {
            let _ = k.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A request that may fail in transit, as against a copy being killed.
pub async fn try_post(c: &TestCaller, path: &str, body: &Value) -> Option<Resp> {
    let res = c
        .request(reqwest::Method::POST, path)
        .json(body)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .ok()?;
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let body = res.json::<Value>().await.unwrap_or(Value::Null);
    Some(Resp {
        status,
        body,
        headers,
    })
}

/// Every event of `kind`, read from the start, as an admin.
pub async fn all_events(admin: &TestCaller, kind: &str) -> Vec<Value> {
    let mut out = vec![];
    let mut cursor = "0".to_owned();
    loop {
        let r = admin
            .events(&format!("cursor={cursor}&kinds={kind}&limit=1000"))
            .await;
        let page = r.body["events"].as_array().cloned().unwrap_or_default();
        let next = r.body["cursor"].as_str().unwrap_or("").to_owned();
        let done = page.is_empty() || next == cursor;
        out.extend(page);
        if done {
            return out;
        }
        cursor = next;
    }
}
