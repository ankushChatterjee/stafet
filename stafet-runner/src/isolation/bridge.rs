//! The way into a sandbox that has no network but its own loopback
//! (Linux). Outside, a socket file for each port the agent may use; inside,
//! [`enter`] listens on the same port of the sandbox's loopback and passes
//! each connection to its file. No other port leads anywhere.

use std::{
    os::{fd::AsRawFd, unix::fs::DirBuilderExt},
    path::{Path, PathBuf},
    process::ExitStatus,
};

use tokio::{
    io::copy_bidirectional,
    net::{TcpListener, TcpStream, UnixListener, UnixStream},
    task::JoinSet,
};

/// Where [`enter`] finds the socket files.
pub const SOCKETS: &str = "/run/stafet/ports";

/// The outer half. Dropping it stops it.
#[derive(Debug)]
pub struct Bridge {
    _tasks: JoinSet<()>,
}

impl Bridge {
    /// A socket file in `dir` for each of `ports`, named by its number.
    pub fn start(dir: &Path, ports: &[u16]) -> std::io::Result<Self> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        // A socket's path may be 107 bytes at most and an attempt's folder is
        // often longer; through the open folder it is always short.
        let open = std::fs::File::open(dir)?;
        let short = PathBuf::from(format!("/proc/self/fd/{}", open.as_raw_fd()));
        let mut tasks = JoinSet::new();
        for &port in ports {
            let listener = UnixListener::bind(short.join(port.to_string()))?;
            tasks.spawn(async move {
                loop {
                    let Ok((mut agent, _)) = listener.accept().await else {
                        continue;
                    };
                    tokio::spawn(async move {
                        if let Ok(mut to) = TcpStream::connect(("127.0.0.1", port)).await {
                            let _ = copy_bidirectional(&mut agent, &mut to).await;
                        }
                    });
                }
            });
        }
        Ok(Self { _tasks: tasks })
    }
}

/// The inner half, the first program in the sandbox: opens `ports` on its
/// loopback, runs `argv`, and answers how that ended.
pub async fn enter(ports: &[u16], argv: &[String]) -> std::io::Result<i32> {
    // `TERM` goes to the whole group. The agent gets it with its default
    // meaning, since a handler is not inherited; this waits for the agent.
    let _term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let (prog, args) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::other("no command to run"))?;
    for &port in ports {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        tokio::spawn(async move {
            loop {
                let Ok((mut agent, _)) = listener.accept().await else {
                    continue;
                };
                tokio::spawn(async move {
                    let to = UnixStream::connect(Path::new(SOCKETS).join(port.to_string()));
                    if let Ok(mut to) = to.await {
                        let _ = copy_bidirectional(&mut agent, &mut to).await;
                    }
                });
            }
        });
    }
    let status = tokio::process::Command::new(prog)
        .args(args)
        .status()
        .await?;
    Ok(code(status))
}

/// As a shell says it: 128 and the signal's number for one a signal ended.
fn code(s: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    s.code().unwrap_or_else(|| 128 + s.signal().unwrap_or(0))
}
