//! Starting the agent's process and stopping it. The process leads a group
//! of its own, so stopping it stops everything it started that stayed in
//! the group: TERM to the group, then KILL after a grace period.

use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nix::{
    errno::Errno,
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};

use crate::error::{Error, Result};

/// What to start, as isolation leaves it.
#[derive(Debug, Clone)]
pub struct Launch {
    pub argv: Vec<String>,
    /// The whole environment: nothing else is passed on.
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
}

/// The end of each output stream, bounded, and when it last moved.
#[derive(Debug)]
pub struct Output {
    cap: usize,
    inner: Mutex<OutputInner>,
}

#[derive(Debug)]
struct OutputInner {
    stdout: VecDeque<u8>,
    stderr: VecDeque<u8>,
    total: u64,
    last: Instant,
}

impl Output {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            inner: Mutex::new(OutputInner {
                stdout: VecDeque::new(),
                stderr: VecDeque::new(),
                total: 0,
                last: Instant::now(),
            }),
        }
    }

    fn push(&self, err: bool, chunk: &[u8]) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cap = self.cap;
        let buf = if err { &mut g.stderr } else { &mut g.stdout };
        let tail = &chunk[chunk.len().saturating_sub(cap)..];
        buf.extend(tail);
        let over = buf.len().saturating_sub(cap);
        buf.drain(..over);
        g.total += chunk.len() as u64;
        g.last = Instant::now();
    }

    /// The last bytes of standard output, at most the cap.
    pub fn stdout(&self) -> String {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&g.stdout.iter().copied().collect::<Vec<_>>()).into_owned()
    }

    pub fn stderr(&self) -> String {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&g.stderr.iter().copied().collect::<Vec<_>>()).into_owned()
    }

    /// Bytes held now, both streams.
    pub fn held(&self) -> usize {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.stdout.len() + g.stderr.len()
    }

    pub fn total(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).total
    }

    pub fn last_output(&self) -> Instant {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).last
    }
}

/// A started process.
pub struct Process {
    child: Child,
    pub pid: i32,
    pub output: Arc<Output>,
    readers: Vec<tokio::task::JoinHandle<()>>,
}

/// How a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    /// Ended by a signal, ours or another's.
    Signal,
}

impl Process {
    /// Starts `launch` in a group of its own with only `launch.env`, writes
    /// `stdin` and closes it, and keeps the last `cap` bytes of each stream.
    pub fn spawn(launch: &Launch, stdin: Vec<u8>, cap: usize) -> Result<Self> {
        let (prog, args) = launch
            .argv
            .split_first()
            .ok_or_else(|| Error::Start("empty command".into()))?;
        let mut cmd = Command::new(prog);
        cmd.args(args)
            .env_clear()
            .envs(&launch.env)
            .current_dir(&launch.cwd)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);
        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Start(format!("{prog}: {e}")))?;
        let pid = child
            .id()
            .and_then(|p| i32::try_from(p).ok())
            .ok_or_else(|| Error::Start("the process has no pid".into()))?;
        let output = Arc::new(Output::new(cap));
        let mut readers = vec![];
        if let Some(out) = child.stdout.take() {
            readers.push(tokio::spawn(read(out, output.clone(), false)));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(tokio::spawn(read(err, output.clone(), true)));
        }
        if let Some(mut si) = child.stdin.take() {
            tokio::spawn(async move {
                let _ = si.write_all(&stdin).await;
            });
        }
        Ok(Self {
            child,
            pid,
            output,
            readers,
        })
    }

    pub async fn wait(&mut self) -> Exit {
        match self.child.wait().await {
            Ok(s) => s.code().map_or(Exit::Signal, Exit::Code),
            Err(_) => Exit::Signal,
        }
    }

    /// Stops the whole group and reaps the leader: TERM, then KILL after
    /// `grace`. Also run after a normal exit, for anything it left behind.
    pub async fn stop(&mut self, grace: Duration) -> Exit {
        let g = Pid::from_raw(self.pid);
        let _ = killpg(g, Signal::SIGTERM);
        let until = Instant::now() + grace;
        let mut exit = None;
        loop {
            if exit.is_none()
                && let Ok(Some(s)) = self.child.try_wait()
            {
                exit = Some(s.code().map_or(Exit::Signal, Exit::Code));
            }
            // Until the leader is reaped it counts as a member.
            if exit.is_some() && !group_alive(self.pid) {
                break;
            }
            if Instant::now() >= until {
                let _ = killpg(g, Signal::SIGKILL);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let exit = match exit {
            Some(e) => e,
            None => self.wait().await,
        };
        // Output pipes close once nothing in the group holds them.
        for r in self.readers.drain(..) {
            let _ = tokio::time::timeout(Duration::from_secs(1), r).await;
        }
        exit
    }
}

async fn read(mut r: impl AsyncRead + Unpin, out: Arc<Output>, err: bool) {
    let mut buf = vec![0u8; 16 * 1024];
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        out.push(err, &buf[..n]);
    }
}

/// Whether any process is left in group `pgid`.
pub fn group_alive(pgid: i32) -> bool {
    !matches!(killpg(Pid::from_raw(pgid), None), Err(Errno::ESRCH))
}

/// TERM to a group that is not our child's, KILL after `grace` if any of
/// it is left.
pub async fn stop_group(pgid: i32, grace: Duration) {
    if pgid <= 1 {
        return;
    }
    let g = Pid::from_raw(pgid);
    if killpg(g, Signal::SIGTERM).is_err() {
        return;
    }
    let until = Instant::now() + grace;
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if !group_alive(pgid) {
            return;
        }
    }
    let _ = killpg(g, Signal::SIGKILL);
}
