//! What a runner step can fail with. Each becomes the text of a settled
//! task, so it says what failed in words a person can act on.

use std::time::{Duration, Instant};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("config: {0}")]
    Config(String),
    #[error("package: {0}")]
    Package(String),
    #[error("workspace: {0}")]
    Workspace(String),
    #[error("isolation: {0}")]
    Isolation(String),
    #[error("credential {name}: {why}")]
    Credential { name: String, why: String },
    /// The credential store, the board or a git host stayed away: no fault
    /// of the task's.
    #[error("{0}")]
    Away(String),
    #[error("start: {0}")]
    Start(String),
    #[error(transparent)]
    Board(#[from] stafet_client::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// How long an attempt waits for what is away, before it gives the task back
/// without counting the attempt.
pub(crate) const AWAY: Duration = Duration::from_secs(60);

/// What git, curl and ssh say when the host cannot be reached or cannot
/// answer now. Anything else, such as a repo that is not there, is final.
const UNREACHABLE: [&str; 11] = [
    "could not resolve host",
    "temporary failure in name resolution",
    "failed to connect",
    "couldn't connect",
    "connection refused",
    "connection reset",
    "timed out",
    "network is unreachable",
    "no route to host",
    "returned error: 429",
    "returned error: 50",
];

/// Whether what git printed says its host is away.
pub(crate) fn git_is_away(stderr: &str) -> bool {
    let s = stderr.to_lowercase();
    UNREACHABLE.iter().any(|u| s.contains(u))
}

/// Tries again while the answer is [`Error::Away`], for up to `wait`.
pub(crate) async fn patiently<T, F>(wait: Duration, mut step: impl FnMut() -> F) -> Result<T>
where
    F: Future<Output = Result<T>>,
{
    let until = Instant::now() + wait;
    let backoff = stafet_client::Retry::default();
    let mut tries = 0;
    loop {
        match step().await {
            Err(Error::Away(_)) if Instant::now() < until => {
                tries += 1;
                tokio::time::sleep(backoff.delay(tries)).await;
            }
            r => return r,
        }
    }
}

impl Error {
    pub(crate) fn config(m: impl Into<String>) -> Self {
        Self::Config(m.into())
    }

    pub(crate) fn credential(name: &str, why: impl Into<String>) -> Self {
        Self::Credential {
            name: name.into(),
            why: why.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn git_tells_a_host_that_is_away_from_a_repo_that_is_not_there() {
        // Nothing listens on a port that was just given back.
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = gone.local_addr().unwrap();
        drop(gone);
        let said = |url: &str| {
            let o = Command::new("git").args(["ls-remote", url]).output();
            String::from_utf8_lossy(&o.unwrap().stderr).into_owned()
        };
        let away = said(&format!("http://{at}/acme/web.git"));
        assert!(git_is_away(&away), "{away}");
        let wrong = said("/nowhere/acme/web.git");
        assert!(!wrong.is_empty() && !git_is_away(&wrong), "{wrong}");
        assert!(!git_is_away(
            "fatal: Authentication failed for 'https://x/'"
        ));
    }

    #[tokio::test]
    async fn what_is_away_is_waited_for_and_what_is_wrong_is_not() {
        let run = |wait: u64, fail: u32, e: fn() -> Error| async move {
            let mut n = 0;
            let r = patiently(Duration::from_millis(wait), || {
                n += 1;
                let r = if n > fail { Ok(()) } else { Err(e()) };
                async { r }
            })
            .await;
            (r, n)
        };
        let away = || Error::Away("git".into());
        assert!(matches!(run(5000, 2, away).await, (Ok(()), 3)));
        assert!(matches!(run(0, 9, away).await, (Err(Error::Away(_)), 1)));
        let wrong = || Error::Workspace("no such repo".into());
        assert!(matches!(run(5000, 1, wrong).await, (Err(_), 1)));
    }
}
