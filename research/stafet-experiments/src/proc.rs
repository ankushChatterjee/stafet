//! A process the experiment starts, kills and starts again, with its
//! output appended to a log file.

use std::{
    fs::OpenOptions,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use nix::{sys::signal, unistd::Pid};
use tokio::process::{Child, Command};

#[derive(Clone, Debug)]
pub struct Spec {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub log_dir: PathBuf,
}

pub struct Proc {
    pub spec: Spec,
    child: Option<Child>,
    pub starts: u32,
}

impl Proc {
    pub fn new(spec: Spec) -> Self {
        Self {
            spec,
            child: None,
            starts: 0,
        }
    }

    pub fn start(&mut self) {
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.spec.log_dir.join(format!("{}.log", self.spec.name)))
            .expect("a log file");
        let mut c = Command::new(&self.spec.program);
        c.args(&self.spec.args)
            .envs(self.spec.env.iter().cloned())
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log"))
            .stderr(log);
        self.child = Some(c.spawn().expect("spawn"));
        self.starts += 1;
    }

    pub fn pid(&self) -> Option<i32> {
        self.child
            .as_ref()
            .and_then(Child::id)
            .and_then(|p| i32::try_from(p).ok())
    }

    pub fn running(&mut self) -> bool {
        matches!(self.child.as_mut().map(Child::try_wait), Some(Ok(None)))
    }

    pub fn signal(&self, s: signal::Signal) {
        if let Some(p) = self.pid() {
            let _ = signal::kill(Pid::from_raw(p), s);
        }
    }

    /// kill -9, and waits for it to go.
    pub async fn kill9(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.start_kill();
            let _ = c.wait().await;
        }
    }

    /// Ctrl-C, then kill -9 after `grace`.
    pub async fn interrupt(&mut self, grace: Duration) {
        self.signal(signal::Signal::SIGCONT);
        self.signal(signal::Signal::SIGINT);
        if let Some(mut c) = self.child.take()
            && tokio::time::timeout(grace, c.wait()).await.is_err()
        {
            let _ = c.start_kill();
            let _ = c.wait().await;
        }
    }
}

/// Runs `stafet` once with `home` as its state folder; answers stdout, or
/// stderr as the error.
pub async fn stafet(home: &Path, env: &[(&str, &str)], args: &[&str]) -> Result<String, String> {
    let out = Command::new(crate::stafet_bin())
        .args(args)
        .env("STAFET_HOME", home)
        .envs(env.iter().map(|(k, v)| (*k, *v)))
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "stafet {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

/// Pids of processes whose command line contains `marker`.
pub fn with_marker(marker: &str) -> Vec<i32> {
    let out = std::process::Command::new("pgrep")
        .args(["-f", marker])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    out.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

/// CPU seconds and resident bytes of a process, from `ps`.
pub fn usage(pid: i32) -> Option<(f64, u64)> {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=,rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let mut it = s.split_whitespace();
    let time = it.next()?;
    let rss: u64 = it.next()?.parse().ok()?;
    // [[hh:]mm:]ss.cc
    let mut secs = 0.0;
    for part in time.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().ok()?;
    }
    Some((secs, rss * 1024))
}

/// CPU seconds of the server and of every Postgres process of the cluster.
pub fn cpu(server: i32, pg_dir: &Path) -> (f64, u64, f64) {
    let (s_cpu, s_rss) = usage(server).unwrap_or((0.0, 0));
    let pids = std::process::Command::new("pgrep")
        .args(["-f", &pg_dir.display().to_string()])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut pg = 0.0;
    for p in pids.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
        pg += usage(p).map_or(0.0, |u| u.0);
        // The postmaster's children: backends and workers.
        let kids = std::process::Command::new("pgrep")
            .args(["-P", &p.to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        for k in kids.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
            pg += usage(k).map_or(0.0, |u| u.0);
        }
    }
    (s_cpu, s_rss, pg)
}
