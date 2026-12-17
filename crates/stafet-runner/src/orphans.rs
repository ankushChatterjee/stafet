//! Records of the process groups a runner started, in its state folder, so
//! a runner that died and came back can stop what it left running.
//!
//! A pid can be reused. Each record keeps its leader's start time; a
//! process with that pid and another start time is someone else's, and
//! its group is left alone.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{error::Result, supervisor};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub pid: i32,
    /// `ps -o lstart=` of the leader when it started.
    pub started: String,
    pub task: String,
    pub epoch: u64,
}

#[derive(Debug, Clone)]
pub struct Records {
    dir: PathBuf,
}

impl Records {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("attempts"),
        }
    }

    fn path(&self, pid: i32) -> PathBuf {
        self.dir.join(format!("{pid}.json"))
    }

    /// Notes a group the moment its leader has started.
    pub fn add(&self, pid: i32, task: &str, epoch: u64) -> Result<Record> {
        fs::create_dir_all(&self.dir)?;
        let r = Record {
            pid,
            started: start_time(pid).unwrap_or_default(),
            task: task.into(),
            epoch,
        };
        let tmp = self.dir.join(format!(".{pid}.tmp"));
        fs::write(&tmp, serde_json::to_vec(&r).unwrap_or_default())?;
        fs::rename(tmp, self.path(pid))?;
        Ok(r)
    }

    pub fn remove(&self, pid: i32) {
        let _ = fs::remove_file(self.path(pid));
    }

    pub fn list(&self) -> Vec<Record> {
        let Ok(rd) = fs::read_dir(&self.dir) else {
            return vec![];
        };
        rd.filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "json")
                .then(|| fs::read(&p).ok())
                .flatten()
                .and_then(|b| serde_json::from_slice(&b).ok())
        })
        .collect()
    }

    /// Stops every recorded group that is still ours, and forgets them all.
    /// Answers the records whose groups were stopped.
    pub async fn clean_up(&self, grace: Duration) -> Vec<Record> {
        let mut stopped = vec![];
        for r in self.list() {
            if still_ours(&r) {
                tracing::warn!(pid = r.pid, task = %r.task, "stopping a group left from before");
                supervisor::stop_group(r.pid, grace).await;
                stopped.push(r.clone());
            }
            self.remove(r.pid);
        }
        stopped
    }
}

/// The leader is the same process, or gone with members of its group left.
fn still_ours(r: &Record) -> bool {
    match start_time(r.pid) {
        Some(now) => !r.started.is_empty() && now == r.started,
        // No leader: only members of the old group can hold its id.
        None => supervisor::group_alive(r.pid),
    }
}

/// When process `pid` started, as `ps` says it; `None` if there is none.
pub fn start_time(pid: i32) -> Option<String> {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !s.is_empty()).then_some(s)
}
