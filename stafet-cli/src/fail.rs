//! What a command fails with: a class that fixes the exit code, a reason
//! to branch on, a headline, and at most two ways out. Printed on stderr as
//! `error: <headline>`, or as one JSON document with `--json`.

use std::fmt;

use serde_json::{Value, json};
use stafet_proto::ErrorCode;

/// How the process ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// Something went wrong.
    Error,
    /// The command was used wrongly, or there is no board to use.
    Misuse,
    /// Ctrl-C.
    Interrupted,
    /// A code of the command's own, such as `task wait`'s.
    Code(u8),
}

impl Exit {
    pub fn code(self) -> u8 {
        match self {
            Self::Error => 1,
            Self::Misuse => 2,
            Self::Interrupted => 130,
            Self::Code(c) => c,
        }
    }
}

#[derive(Debug)]
pub struct Fail {
    pub exit: Exit,
    pub reason: String,
    pub headline: String,
    /// At most two: a command to run, or a sentence.
    pub ways: Vec<String>,
    /// What the board answered, for `--json`.
    pub data: Option<Value>,
}

pub type Result<T, E = Fail> = std::result::Result<T, E>;

impl Fail {
    pub fn new(exit: Exit, reason: &str, headline: impl Into<String>) -> Self {
        Self {
            exit,
            reason: reason.into(),
            headline: headline.into(),
            ways: vec![],
            data: None,
        }
    }

    pub fn error(reason: &str, headline: impl Into<String>) -> Self {
        Self::new(Exit::Error, reason, headline)
    }

    pub fn misuse(headline: impl Into<String>) -> Self {
        Self::new(Exit::Misuse, "misuse", headline)
    }

    pub fn interrupted() -> Self {
        Self::new(Exit::Interrupted, "interrupted", "interrupted")
    }

    pub fn way(mut self, w: impl Into<String>) -> Self {
        if self.ways.len() < 2 {
            self.ways.push(w.into());
        }
        self
    }

    /// A failure from the board or the client, said as what the command
    /// was `doing`: "cannot claim the task: ...".
    pub fn client(doing: &str, e: stafet_client::Error) -> Self {
        use stafet_client::Error as E;
        match e {
            E::Api { error, .. } => {
                let mut f = Fail::error(
                    error.code.as_str(),
                    format!("cannot {doing}: {}", error.message),
                );
                f.data = error.data.clone();
                if let Some(h) = &error.hint {
                    f = f.way(h.clone());
                }
                match error.code {
                    ErrorCode::Unauthenticated => f.way("stafet login"),
                    ErrorCode::StaleClaim => f.way("the claim has ended; claim the task again"),
                    ErrorCode::Busy => f.way("try again in a moment"),
                    _ => f,
                }
            }
            E::Transport(m) if m.contains("certificate") => {
                Fail::error("certificate", format!("cannot {doing}: {m}"))
                    .way("with a private CA, set SSL_CERT_FILE to its certificate")
            }
            E::Transport(m) => Fail::error("unreachable", format!("cannot {doing}: {m}"))
                .way("check that the server is running and STAFET_URL is right"),
            E::Store(m) => Fail::error(
                "store_unavailable",
                format!("cannot {doing}: the credential store is not available: {m}"),
            )
            .way("try again in a moment; the server's log says why if it does not start"),
            E::Config(m) if m.starts_with("not signed in") => {
                Fail::new(Exit::Misuse, "not_signed_in", m).way("stafet login")
            }
            E::Config(m) => Fail::new(Exit::Misuse, "config", m),
            E::Credential(m) => {
                Fail::error("credential", format!("cannot {doing}: {m}")).way("stafet login")
            }
            E::Decode { status, message } => Fail::error(
                "decode",
                format!("cannot {doing}: unexpected answer ({status}): {message}"),
            ),
            E::Io(e) => Fail::error("io", format!("cannot {doing}: {e}")),
        }
    }

    /// Prints nothing when the headline is empty: the command has said why
    /// itself, as `acp` does for the runner.
    pub fn print(&self, json: bool) {
        if self.headline.is_empty() {
            return;
        }
        if json {
            let mut doc = json!({
                "error": { "reason": self.reason, "message": self.headline, "ways": self.ways }
            });
            if let Some(d) = &self.data {
                doc["error"]["data"] = d.clone();
            }
            eprintln!("{doc}");
            return;
        }
        eprintln!("error: {}", self.headline);
        if !self.ways.is_empty() {
            eprintln!();
            for w in &self.ways {
                eprintln!("  {w}");
            }
        }
    }
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.headline)
    }
}

/// Adds what the command was doing to a client result.
pub trait Doing<T> {
    fn doing(self, what: &str) -> Result<T>;
}

impl<T> Doing<T> for stafet_client::Result<T> {
    fn doing(self, what: &str) -> Result<T> {
        self.map_err(|e| Fail::client(what, e))
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::error("io", e.to_string())
    }
}

impl From<stafet_proto::Invalid> for Fail {
    fn from(e: stafet_proto::Invalid) -> Self {
        Fail::misuse(e.to_string())
    }
}

impl From<stafet_runner::Error> for Fail {
    fn from(e: stafet_runner::Error) -> Self {
        match e {
            stafet_runner::Error::Board(b) => Fail::client("reach the board", b),
            stafet_runner::Error::Config(m) => Fail::new(Exit::Misuse, "config", m),
            other => Fail::error("runner", other.to_string()),
        }
    }
}
