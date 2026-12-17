//! One call of the operator's model command: a JSON document in on
//! standard input, one JSON document out on standard output, in a clean
//! environment, its own process group, within a time and size limit.

use std::{process::Stdio, time::Duration};

use nix::{sys::signal::Signal, unistd::Pid};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

use super::DecideError;
use crate::config::DeciderConfig;

/// What the command gets from our environment besides what is configured.
const BASE_ENV: [&str; 4] = ["PATH", "HOME", "LANG", "TMPDIR"];
/// Standard error kept for the error message.
const STDERR_TAIL: usize = 2048;

pub struct CommandModel {
    argv: Vec<String>,
    timeout: Duration,
    max_output: usize,
    env: Vec<String>,
    slots: Semaphore,
}

impl CommandModel {
    pub fn new(argv: Vec<String>, c: &DeciderConfig) -> Self {
        Self {
            argv,
            timeout: c.timeout(),
            max_output: c.max_output,
            env: c.env.clone(),
            slots: Semaphore::new(c.concurrency.max(1)),
        }
    }

    /// Runs the command once on `doc`, and answers what it printed.
    pub async fn call(&self, doc: &Value) -> Result<Vec<u8>, DecideError> {
        let _slot = self
            .slots
            .acquire()
            .await
            .map_err(|_| DecideError::Spawn("closed".into()))?;
        let (program, args) = self
            .argv
            .split_first()
            .ok_or_else(|| DecideError::Spawn("no command".into()))?;
        let mut cmd = Command::new(program);
        cmd.args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        for k in BASE_ENV
            .iter()
            .copied()
            .chain(self.env.iter().map(String::as_str))
        {
            if let Ok(v) = std::env::var(k) {
                cmd.env(k, v);
            }
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| DecideError::Spawn(format!("{program}: {e}")))?;
        let pid = child.id().and_then(|p| i32::try_from(p).ok());
        let input = serde_json::to_vec(doc).map_err(|e| DecideError::Spawn(e.to_string()))?;
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let max = self.max_output;
        let work = async {
            // Written while the output is read, so neither side waits on a full pipe.
            let write = async {
                if let Some(mut s) = stdin.take() {
                    // A command that exits without reading is judged by its output.
                    let _ = s.write_all(&input).await;
                }
            };
            let out = async {
                let r = capped(stdout, max).await;
                if r.1 {
                    kill(pid);
                }
                r
            };
            let ((), out, err) = tokio::join!(write, out, tail(stderr, STDERR_TAIL));
            let status = child.wait().await;
            (out, err, status)
        };
        let r = tokio::time::timeout(self.timeout, work).await;
        if r.is_err() {
            // Not reaped yet, so the group is still its own.
            kill(pid);
        }
        let (out, err, status) = r.map_err(|_| DecideError::Timeout(self.timeout))?;
        let (out, over) = out;
        if over {
            return Err(DecideError::TooLarge(max));
        }
        let status = status.map_err(|e| DecideError::Spawn(e.to_string()))?;
        if !status.success() {
            let tail = String::from_utf8_lossy(&err).trim().to_owned();
            return Err(DecideError::Exit(status.code(), tail));
        }
        Ok(out)
    }
}

/// The group, so whatever the command started goes too.
fn kill(pid: Option<i32>) {
    if let Some(p) = pid {
        let _ = nix::sys::signal::killpg(Pid::from_raw(p), Signal::SIGKILL);
    }
}

/// Reads to the end, keeping the last `max` bytes, so a chatty command
/// never blocks on a full pipe.
async fn tail<R: AsyncRead + Unpin>(r: Option<R>, max: usize) -> Vec<u8> {
    let Some(mut r) = r else { return vec![] };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    while let Ok(n) = r.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > max {
            buf.drain(..buf.len() - max);
        }
    }
    buf
}

/// Reads up to `max` bytes; answers them and whether there was more.
async fn capped<R: AsyncRead + Unpin>(r: Option<R>, max: usize) -> (Vec<u8>, bool) {
    let Some(mut r) = r else {
        return (vec![], false);
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => return (buf, false),
            Ok(n) => {
                if buf.len() + n > max {
                    let room = max - buf.len();
                    buf.extend_from_slice(&chunk[..room]);
                    return (buf, true);
                }
                buf.extend_from_slice(&chunk[..n]);
            }
        }
    }
}
