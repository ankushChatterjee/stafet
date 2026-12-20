//! The `terminal/*` methods: commands the harness asks us to run, started
//! in the workspace as their own process group, their output kept up to a
//! limit from its end. Only the working folder is confined here; what the
//! command can reach is the runner's isolation's to limit.

use std::{
    collections::HashMap,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use nix::{sys::signal::Signal, unistd::Pid};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

use super::fs::{Workspace, parse};
use crate::rpc::RpcError;

/// Terminals open at once.
pub const MAX_TERMINALS: usize = 16;
/// Output kept per terminal when the harness asks for no limit, or more.
pub const MAX_OUTPUT: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Exit {
    code: Option<i32>,
    signal: Option<i32>,
}

struct Term {
    pid: Option<u32>,
    out: Arc<Mutex<Output>>,
    exit: watch::Receiver<Option<Exit>>,
}

#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    limit: usize,
    truncated: bool,
}

impl Output {
    /// Keeps the last `limit` bytes, cut at a character boundary.
    fn push(&mut self, b: &[u8]) {
        self.bytes.extend_from_slice(b);
        if self.bytes.len() > self.limit {
            let mut cut = self.bytes.len() - self.limit;
            while cut < self.bytes.len() && (self.bytes[cut] & 0xC0) == 0x80 {
                cut += 1;
            }
            self.bytes.drain(..cut);
            self.truncated = true;
        }
    }
}

/// The terminals of one session.
#[derive(Default)]
pub struct Terminals {
    open: Mutex<HashMap<String, Term>>,
    next: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ref {
    terminal_id: String,
}

impl Terminals {
    pub fn create(&self, ws: &Workspace, params: Value) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        struct Env {
            name: String,
            value: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct P {
            command: String,
            #[serde(default)]
            args: Vec<String>,
            #[serde(default)]
            env: Vec<Env>,
            cwd: Option<PathBuf>,
            output_byte_limit: Option<usize>,
        }
        let p: P = parse(params)?;
        if lock(&self.open).len() >= MAX_TERMINALS {
            return Err(RpcError::invalid_params("too many terminals are open"));
        }
        let cwd = match &p.cwd {
            Some(c) => ws.check_existing(c)?,
            None => ws.root().to_path_buf(),
        };
        let mut cmd = Command::new(&p.command);
        cmd.args(&p.args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        for e in p.env {
            cmd.env(e.name, e.value);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| RpcError::internal(format!("cannot start {}: {e}", p.command)))?;
        let limit = p.output_byte_limit.unwrap_or(MAX_OUTPUT).min(MAX_OUTPUT);
        let out = Arc::new(Mutex::new(Output {
            limit,
            ..Output::default()
        }));
        let (tx, rx) = watch::channel(None);
        let readers = [
            child
                .stdout
                .take()
                .map(|s| tokio::spawn(pump(s, out.clone()))),
            child
                .stderr
                .take()
                .map(|s| tokio::spawn(pump(s, out.clone()))),
        ];
        let pid = child.id();
        tokio::spawn(async move {
            let status = child.wait().await;
            for r in readers.into_iter().flatten() {
                let _ = r.await;
            }
            let exit = match status {
                Ok(s) => {
                    use std::os::unix::process::ExitStatusExt;
                    Exit {
                        code: s.code(),
                        signal: s.signal(),
                    }
                }
                Err(_) => Exit {
                    code: None,
                    signal: None,
                },
            };
            let _ = tx.send(Some(exit));
        });
        let id = format!("term_{}", self.next.fetch_add(1, Ordering::Relaxed) + 1);
        lock(&self.open).insert(id.clone(), Term { pid, out, exit: rx });
        Ok(json!({"terminalId": id}))
    }

    fn get<R>(&self, params: Value, f: impl FnOnce(&Term) -> R) -> Result<R, RpcError> {
        let r: Ref = parse(params)?;
        let open = lock(&self.open);
        let t = open
            .get(&r.terminal_id)
            .ok_or_else(|| RpcError::invalid_params("no such terminal"))?;
        Ok(f(t))
    }

    pub fn output(&self, params: Value) -> Result<Value, RpcError> {
        self.get(params, |t| {
            let o = lock(&t.out);
            let mut v = json!({
                "output": String::from_utf8_lossy(&o.bytes),
                "truncated": o.truncated,
            });
            if let Some(e) = *t.exit.borrow() {
                v["exitStatus"] = exit_json(e);
            }
            v
        })
    }

    pub async fn wait_for_exit(&self, params: Value) -> Result<Value, RpcError> {
        let mut rx = self.get(params, |t| t.exit.clone())?;
        let e = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| RpcError::internal("the terminal went away"))?
            .unwrap_or(Exit {
                code: None,
                signal: None,
            });
        Ok(exit_json(e))
    }

    pub fn kill(&self, params: Value) -> Result<Value, RpcError> {
        self.get(params, stop)?;
        Ok(json!({}))
    }

    pub fn release(&self, params: Value) -> Result<Value, RpcError> {
        let r: Ref = parse(params)?;
        let t = lock(&self.open)
            .remove(&r.terminal_id)
            .ok_or_else(|| RpcError::invalid_params("no such terminal"))?;
        stop(&t);
        Ok(json!({}))
    }

    /// Stops every terminal, as the session ends.
    pub fn stop_all(&self) {
        for (_, t) in lock(&self.open).drain() {
            stop(&t);
        }
    }
}

fn stop(t: &Term) {
    if t.exit.borrow().is_none()
        && let Some(pid) = t.pid.and_then(|p| i32::try_from(p).ok())
    {
        let _ = nix::sys::signal::killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

fn exit_json(e: Exit) -> Value {
    let signal = e
        .signal
        .and_then(|s| Signal::try_from(s).ok())
        .map(|s| s.as_str());
    json!({"exitCode": e.code, "signal": signal})
}

async fn pump(mut r: impl tokio::io::AsyncRead + Unpin, out: Arc<Mutex<Output>>) {
    let mut buf = [0u8; 8192];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        lock(&out).push(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_keeps_its_end_on_a_char_boundary() {
        let mut o = Output {
            limit: 5,
            ..Output::default()
        };
        o.push("ab".as_bytes());
        assert!(!o.truncated);
        o.push("cdéf".as_bytes());
        assert!(o.truncated);
        assert!(std::str::from_utf8(&o.bytes).is_ok());
        assert!(o.bytes.len() <= 5);
        assert!(o.bytes.ends_with(b"f"));
    }

    #[tokio::test]
    async fn runs_in_the_workspace_and_reports_exit() {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        let t = Terminals::default();
        let r = t
            .create(
                &ws,
                json!({"command": "sh", "args": ["-c", "pwd; echo err >&2; exit 3"]}),
            )
            .unwrap();
        let id = json!({"sessionId": "s", "terminalId": r["terminalId"]});
        let e = t.wait_for_exit(id.clone()).await.unwrap();
        assert_eq!(e["exitCode"], 3);
        let o = t.output(id.clone()).unwrap();
        let text = o["output"].as_str().unwrap();
        assert!(text.contains(ws.root().to_str().unwrap()), "{text}");
        assert!(text.contains("err"));
        t.release(id.clone()).unwrap();
        assert!(t.output(id).is_err());
        let outside = t.create(&ws, json!({"command": "true", "cwd": "/"}));
        assert!(outside.is_err());
    }
}
