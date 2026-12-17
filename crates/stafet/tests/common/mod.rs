//! Running `stafet` as a person would: a subprocess with its own state
//! folder, against a real server on a real Postgres.

#![allow(dead_code)]

use std::{
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::Value;
use stafet_testkit::TestServer;

pub const BIN: &str = env!("CARGO_BIN_EXE_stafet");

/// The checkout's `examples/` folder.
pub fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

/// One person's machine: a state folder, and the variables every command
/// there runs with.
pub struct Machine {
    pub home: tempfile::TempDir,
    pub env: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    #[track_caller]
    pub fn ok(self) -> Self {
        assert_eq!(
            self.code, 0,
            "stdout: {}\nstderr: {}",
            self.stdout, self.stderr
        );
        self
    }

    #[track_caller]
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.stdout)
            .unwrap_or_else(|e| panic!("not JSON ({e}): {}\n{}", self.stdout, self.stderr))
    }

    #[track_caller]
    pub fn err_json(&self) -> Value {
        serde_json::from_str(self.stderr.trim())
            .unwrap_or_else(|e| panic!("stderr not JSON ({e}): {}", self.stderr))
    }

    pub fn all(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

impl Machine {
    pub fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let env = vec![(
            "STAFET_HOME".into(),
            home.path().join("stafet").display().to_string(),
        )];
        Self { home, env }
    }

    /// The state folder.
    pub fn state(&self) -> PathBuf {
        self.home.path().join("stafet")
    }

    pub fn with(mut self, k: &str, v: &str) -> Self {
        self.env.retain(|(x, _)| x != k);
        self.env.push((k.into(), v.into()));
        self
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(BIN);
        c.args(args)
            .env_clear()
            .env("PATH", path_with_bin())
            .env("HOME", self.home.path())
            .envs(self.env.iter().map(|(k, v)| (k, v)));
        c
    }

    /// Runs to the end with `stdin`, off the async workers.
    pub async fn run_in(&self, args: &[&str], stdin: &str) -> Out {
        let mut c = self.command(args);
        let input = stdin.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut child = c
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn stafet");
            let mut si = child.stdin.take().unwrap();
            let _ = si.write_all(input.as_bytes());
            drop(si);
            let o = child.wait_with_output().unwrap();
            Out {
                code: o.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            }
        })
        .await
        .unwrap()
    }

    pub async fn run(&self, args: &[&str]) -> Out {
        self.run_in(args, "").await
    }
}

/// `PATH` with this build's `stafet` first, as an agent's run finds it.
pub fn path_with_bin() -> String {
    let dir = Path::new(BIN).parent().unwrap().display().to_string();
    format!("{dir}:/usr/bin:/bin:/usr/sbin:/sbin")
}

/// The bootstrap invite a test server wrote for `user:admin`.
pub fn bootstrap_invite(s: &TestServer) -> PathBuf {
    std::env::temp_dir().join(format!("{}.invite", s.db.name()))
}

/// A machine signed in as the first admin, through `stafet login --invite`.
pub async fn admin(s: &TestServer) -> Machine {
    let m = Machine::new();
    let inv = bootstrap_invite(s);
    m.run(&["--url", &s.url, "login", "--invite", inv.to_str().unwrap()])
        .await
        .ok();
    m
}

/// An agent, registered from its folder in `examples/`, with an API key
/// for it written to a private file. Answers a machine that acts as it.
pub async fn agent_machine(admin: &Machine, s: &TestServer, example: &str) -> Machine {
    admin
        .run(&["team", "demo", "--member", "user:admin"])
        .await
        .ok();
    let dir = examples().join(example);
    admin
        .run(&["agent", "apply", dir.to_str().unwrap()])
        .await
        .ok();
    let key = admin.state().join(format!("{example}.key"));
    admin
        .run(&[
            "api-key",
            "new",
            &format!("agent:demo/{example}"),
            "--name",
            "test",
            "--out",
            key.to_str().unwrap(),
        ])
        .await
        .ok();
    let token = std::fs::read_to_string(&key).unwrap().trim().to_owned();
    let m = Machine::new();
    m.with("STAFET_URL", &s.url).with("STAFET_TOKEN", &token)
}

/// Every file and folder under `dir` that others could read.
pub fn loose_files(dir: &Path) -> Vec<String> {
    let mut bad = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            if meta.permissions().mode() & 0o077 != 0 {
                bad.push(format!("{} {:o}", p.display(), meta.permissions().mode()));
            }
            if meta.is_dir() {
                stack.push(p);
            }
        }
    }
    bad
}

pub fn id_of(o: &Out) -> String {
    o.json()["id"].as_str().expect("an id").to_owned()
}

/// A test server with a master key, so it keeps secrets.
pub async fn server_with_keys() -> TestServer {
    let dir = tempfile::tempdir().unwrap().keep();
    let key = dir.join("master-key");
    stafet_server::generate_master_key(&key).unwrap();
    TestServer::start_with(move |c| c.master_key_file = Some(key)).await
}
