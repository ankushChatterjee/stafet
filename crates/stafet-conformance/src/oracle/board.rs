//! The oracle's board side: Vercel's board run locally (`vb serve`), in a
//! temporary folder on a free loopback port, over its HTTP API. The owner
//! is the board's own user; the two workers are its profiles `w0` and
//! `w1`, which a task names as `<owner>+w0`.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use reqwest::Method;
use serde_json::{Value, json};
use tokio::process::{Child, Command};

use super::{Adapter, Class, Op, Res, View, token_of};

/// A `vb serve` this process started, stopped and removed on drop.
pub struct BoardProcess {
    child: Child,
    dir: PathBuf,
    pub url: String,
    token: String,
    pub handle: String,
}

impl BoardProcess {
    /// Starts the board CLI at `cli` (its `dist/cli.mjs`) with `node`.
    pub async fn start(cli: &Path) -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!(
            "stafet-oracle-{}-{}",
            std::process::id(),
            fastrand::u32(..)
        ));
        std::fs::create_dir_all(dir.join("xdg")).map_err(|e| e.to_string())?;
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map_err(|e| e.to_string())?
            .port();
        let child = Command::new("node")
            .arg(cli)
            .args([
                "serve",
                "--port",
                &port.to_string(),
                "--no-inspect",
                "--no-open",
                "--dir",
            ])
            .arg(dir.join("board"))
            .env("XDG_CONFIG_HOME", dir.join("xdg"))
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("cannot start node: {e}"))?;
        let local = dir.join("xdg/board/local");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let found = std::fs::read_dir(&local)
                .ok()
                .and_then(|mut d| d.next())
                .and_then(|e| e.ok());
            if let Some(entry) = found {
                let v: Value = std::fs::read(entry.path())
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(Value::Null);
                if let (Some(url), Some(token), Some(handle)) =
                    (v["url"].as_str(), v["token"].as_str(), v["handle"].as_str())
                {
                    let me = Self {
                        child,
                        dir,
                        url: url.trim_end_matches('/').to_owned(),
                        token: token.into(),
                        handle: handle.into(),
                    };
                    let up = reqwest::Client::new()
                        .get(format!("{}/channels", me.url))
                        .bearer_auth(&me.token)
                        .send()
                        .await;
                    if up.is_ok() {
                        return Ok(me);
                    }
                    return Err("the board started but does not answer".into());
                }
            }
            if Instant::now() > deadline {
                return Err("the board did not start in 30 s".into());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

impl Drop for BoardProcess {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub struct Board {
    http: reqwest::Client,
    url: String,
    token: String,
    owner: String,
    channel: String,
    ids: Vec<String>,
    /// Each task's claims: (worker, epoch, token), oldest first.
    claims: Vec<Vec<(u8, u64, String)>>,
}

struct Answer {
    status: u16,
    body: Value,
}

fn class(code: &str) -> Class {
    match code {
        "claim_lost" => Class::Stale,
        "task_claimed" | "task_blocked" | "task_finished" | "task_waiting" | "task_assigned" => {
            Class::WrongState
        }
        "invalid_needs" | "invalid" | "bad_request" => Class::Invalid,
        "forbidden" | "task_not_owned" => Class::Forbidden,
        c => Class::Other(c.to_owned()),
    }
}

impl Board {
    pub fn new(p: &BoardProcess) -> Self {
        Self {
            http: reqwest::Client::new(),
            url: p.url.clone(),
            token: p.token.clone(),
            owner: format!("local:user:{}", p.handle),
            channel: String::new(),
            ids: vec![],
            claims: vec![],
        }
    }

    async fn call(&self, path: &str, profile: Option<u8>, body: Value) -> Result<Answer, String> {
        self.send(Method::POST, path, profile, Some(body)).await
    }

    async fn send(
        &self,
        m: Method,
        path: &str,
        profile: Option<u8>,
        body: Option<Value>,
    ) -> Result<Answer, String> {
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.url))
            .bearer_auth(&self.token);
        if let Some(w) = profile {
            rb = rb.header("x-board-profile", format!("w{w}"));
        }
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.map_err(|e| format!("board {path}: {e}"))?;
        let status = r.status().as_u16();
        let body = r.json().await.unwrap_or(Value::Null);
        Ok(Answer { status, body })
    }

    fn res(a: &Answer) -> Res {
        if a.status < 300 {
            Res::Ok
        } else {
            Res::Err(class(a.body["error"]["code"].as_str().unwrap_or("")))
        }
    }

    fn worker_of(&self, actor: &Value) -> Option<u8> {
        match actor.as_str()?.strip_prefix(&self.owner)? {
            "+w0" => Some(0),
            "+w1" => Some(1),
            _ => None,
        }
    }

    fn needs(&self, idx: &[usize]) -> Option<Vec<String>> {
        idx.iter().map(|i| self.ids.get(*i).cloned()).collect()
    }
}

impl Adapter for Board {
    async fn begin(&mut self, seed: u64) -> Result<(), String> {
        self.channel = format!("s{seed}-{}", fastrand::u32(..));
        self.ids.clear();
        self.claims.clear();
        Ok(())
    }

    async fn apply(&mut self, op: &Op) -> Result<Res, String> {
        let id = |t: &usize| self.ids.get(*t).cloned();
        let a = match op {
            Op::Create { worker, needs } => {
                let Some(needs) = self.needs(needs) else {
                    return Ok(Res::Nothing);
                };
                let body = json!({"channel": self.channel, "text": "oracle", "for": format!("{}+w{worker}", self.owner), "needs": needs});
                let a = self.call("/tasks", None, body).await?;
                if let Some(id) = a.body["task"]["id"].as_str().filter(|_| a.status < 300) {
                    self.ids.push(id.to_owned());
                    self.claims.push(vec![]);
                }
                a
            }
            Op::Claim { worker, task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                let a = self
                    .call(
                        &format!("/tasks/{id}/claim"),
                        Some(*worker),
                        json!({"lease": 300}),
                    )
                    .await?;
                if a.status >= 300 {
                    // Every reason not to claim is a 409 here, a null there.
                    return Ok(match a.status {
                        409 => Res::Err(Class::NotClaimed),
                        _ => Self::res(&a),
                    });
                }
                let c = &a.body["claim"];
                let (Some(epoch), Some(token)) = (c["epoch"].as_u64(), c["token"].as_str()) else {
                    return Err("a claim with no epoch or token".into());
                };
                self.claims[*task].push((*worker, epoch, token.to_owned()));
                a
            }
            Op::Renew { task, old }
            | Op::Complete { task, old }
            | Op::Fail { task, old }
            | Op::Release { task, old }
            | Op::HolderBlock { task, old } => {
                let (Some(id), Some((w, epoch, token))) =
                    (id(task), token_of(&self.claims, *task, *old))
                else {
                    return Ok(Res::Nothing);
                };
                let proof = json!({"epoch": epoch, "token": token});
                let (route, mut body) = match op {
                    Op::Renew { .. } => ("renew", json!({"lease": 300})),
                    Op::Complete { .. } => ("complete", json!({"result": "done"})),
                    Op::Fail { .. } => ("fail", json!({"reason": "no"})),
                    Op::Release { .. } => ("release", json!({})),
                    _ => ("block", json!({"reason": "which?", "kind": "question"})),
                };
                for (k, v) in proof.as_object().into_iter().flatten() {
                    body[k] = v.clone();
                }
                self.call(&format!("/tasks/{id}/{route}"), Some(w), body)
                    .await?
            }
            Op::OwnerBlock { task }
            | Op::Unblock { task }
            | Op::Cancel { task }
            | Op::Reopen { task } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                let (route, body) = match op {
                    Op::OwnerBlock { .. } => {
                        ("block", json!({"reason": "which?", "kind": "question"}))
                    }
                    Op::Unblock { .. } => ("unblock", json!({})),
                    Op::Cancel { .. } => ("cancel", json!({"reason": "stop"})),
                    _ => ("reopen", json!({})),
                };
                self.call(&format!("/tasks/{id}/{route}"), None, body)
                    .await?
            }
            Op::Assign { task, worker } => {
                let Some(id) = id(task) else {
                    return Ok(Res::Nothing);
                };
                let body = json!({"for": format!("{}+w{worker}", self.owner)});
                self.call(&format!("/tasks/{id}/assign"), None, body)
                    .await?
            }
            Op::SetNeeds { task, needs } => {
                let (Some(id), Some(needs)) = (id(task), self.needs(needs)) else {
                    return Ok(Res::Nothing);
                };
                self.call(&format!("/tasks/{id}/needs"), None, json!({"needs": needs}))
                    .await?
            }
        };
        Ok(Self::res(&a))
    }

    async fn views(&mut self) -> Result<Vec<View>, String> {
        let mut out = vec![];
        for id in &self.ids {
            let a = self
                .send(Method::GET, &format!("/messages/{id}"), None, None)
                .await?;
            let t = &a.body["message"]["task"];
            let state = t["state"]
                .as_str()
                .ok_or_else(|| format!("board task {id}: {}", a.body))?;
            let needs = t["needs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|n| {
                    let n = n
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| n.as_u64().map(|x| x.to_string()))?;
                    self.ids.iter().position(|i| *i == n)
                })
                .collect();
            out.push(View {
                state: state.to_owned(),
                epoch: t["epoch"].as_u64().unwrap_or(0),
                worker: self.worker_of(&t["for"]),
                holder: if state == "claimed" {
                    self.worker_of(&t["claim"]["actor"])
                } else {
                    None
                },
                needs,
            });
        }
        Ok(out)
    }
}
