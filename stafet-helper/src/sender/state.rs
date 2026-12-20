//! What the sender keeps between restarts, one small file per
//! subscription, written only when something changes: it began failing,
//! it recovered, or it was paused. So a restart neither resets the 3-day
//! clock nor costs a write per delivery.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use stafet_proto::Timestamp;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Unix seconds of the first failure since the last success.
    #[serde(default)]
    pub failing_since: Option<i64>,
    /// The subscription as it was when paused. A change to it resumes.
    #[serde(default)]
    pub paused_at: Option<Timestamp>,
}

/// Where the states live; in memory only without a directory.
#[derive(Debug, Clone)]
pub struct Store {
    dir: Option<PathBuf>,
}

impl Store {
    pub fn new(dir: Option<&Path>) -> Self {
        Self {
            dir: dir.map(|d| d.join("sender")),
        }
    }

    fn path(&self, name: &str) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{name}.json")))
    }

    pub fn load(&self, name: &str) -> State {
        let Some(p) = self.path(name) else {
            return State::default();
        };
        match std::fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                tracing::warn!(path = %p.display(), error = %e, "unreadable sender state; starting over");
                State::default()
            }),
            Err(_) => State::default(),
        }
    }

    /// Writes by rename, so a crash leaves the old file or the new one.
    pub fn save(&self, name: &str, s: &State) {
        let Some(p) = self.path(name) else { return };
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(p.parent().expect("a file in a directory"))?;
            let tmp = p.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(s)?)?;
            std::fs::rename(&tmp, &p)
        };
        if let Err(e) = write() {
            tracing::warn!(path = %p.display(), error = %e, "saving sender state");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let s = State {
            failing_since: Some(1_700_000_000),
            paused_at: None,
        };
        Store::new(Some(dir.path())).save("orders", &s);
        assert_eq!(Store::new(Some(dir.path())).load("orders"), s);
        assert_eq!(Store::new(None).load("orders"), State::default());
    }
}
