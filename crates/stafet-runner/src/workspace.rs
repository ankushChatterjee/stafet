//! Where an attempt works: an empty folder, a git worktree, or a folder
//! the operator named. The agent's `run.workspace` picks which.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use stafet_proto::AgentRun;

use crate::{
    config::WorkspacesConfig,
    error::{Error, Result},
};

pub trait Workspace: Send + Sync {
    /// Makes the workspace for an attempt; `fresh` is a new, unused path
    /// it may create.
    fn prepare(&self, run: &AgentRun, fresh: &Path) -> Result<PathBuf>;

    /// Removes what `prepare` made.
    fn remove(&self, path: &Path);
}

/// A new empty folder.
#[derive(Debug, Default)]
pub struct Empty;

impl Workspace for Empty {
    fn prepare(&self, _: &AgentRun, fresh: &Path) -> Result<PathBuf> {
        std::fs::create_dir_all(fresh)?;
        Ok(fresh.to_path_buf())
    }

    fn remove(&self, path: &Path) {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// A detached worktree of a local clone at its `HEAD`, by repo.
#[derive(Debug, Default)]
pub struct Worktree {
    pub repos: std::collections::BTreeMap<String, PathBuf>,
}

impl Worktree {
    fn clone_for(&self, run: &AgentRun) -> Result<&PathBuf> {
        let repo = run
            .runs_on
            .as_ref()
            .and_then(|r| r.repo.as_deref())
            .ok_or_else(|| Error::Workspace("a worktree needs runs_on.repo".into()))?;
        self.repos
            .get(repo)
            .ok_or_else(|| Error::Workspace(format!("no local clone of {repo}")))
    }
}

impl Workspace for Worktree {
    fn prepare(&self, run: &AgentRun, fresh: &Path) -> Result<PathBuf> {
        let clone = self.clone_for(run)?;
        let out = Command::new("git")
            .arg("-C")
            .arg(clone)
            .args(["worktree", "add", "-q", "--detach"])
            .arg(fresh)
            .output()
            .map_err(|e| Error::Workspace(format!("git: {e}")))?;
        if !out.status.success() {
            return Err(Error::Workspace(format!(
                "git worktree add: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(fresh.to_path_buf())
    }

    fn remove(&self, path: &Path) {
        let _ = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["worktree", "remove", "--force", "."])
            .output();
        let _ = std::fs::remove_dir_all(path);
    }
}

/// One fixed folder, shared by every attempt and never removed.
#[derive(Debug)]
pub struct Dir(pub PathBuf);

impl Workspace for Dir {
    fn prepare(&self, _: &AgentRun, _: &Path) -> Result<PathBuf> {
        if !self.0.is_dir() {
            return Err(Error::Workspace(format!(
                "{} is not a folder",
                self.0.display()
            )));
        }
        Ok(self.0.clone())
    }

    fn remove(&self, _: &Path) {}
}

/// The workspace `run.workspace` names: `none` (the default), `worktree`
/// or `dir`.
pub fn choose(run: &AgentRun, c: &WorkspacesConfig) -> Result<Box<dyn Workspace>> {
    match run.workspace.as_deref().unwrap_or("none") {
        "none" => Ok(Box::new(Empty)),
        "worktree" => Ok(Box::new(Worktree {
            repos: c.repos.clone(),
        })),
        "dir" => c
            .dir
            .clone()
            .map(|d| Box::new(Dir(d)) as Box<dyn Workspace>)
            .ok_or_else(|| Error::Workspace("this runner has no dir workspace".into())),
        other => Err(Error::Workspace(format!(
            "{other:?}: use none, worktree or dir"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stafet_proto::RunsOn;

    #[test]
    fn a_worktree_is_made_and_removed() {
        let d = tempfile::tempdir().unwrap();
        let clone = d.path().join("web");
        std::fs::create_dir_all(&clone).unwrap();
        std::fs::write(clone.join("README"), "hi").unwrap();
        let g = |a: &[&str]| {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&clone)
                    .args(a)
                    .output()
                    .unwrap()
                    .status
                    .success()
            )
        };
        g(&["init", "-q"]);
        g(&["add", "."]);
        g(&[
            "-c",
            "user.email=a@b",
            "-c",
            "user.name=a",
            "commit",
            "-qm",
            "x",
        ]);
        let run = AgentRun {
            workspace: Some("worktree".into()),
            runs_on: Some(RunsOn {
                repo: Some("acme/web".into()),
                pool: None,
            }),
            ..Default::default()
        };
        let c = WorkspacesConfig {
            repos: [("acme/web".to_owned(), clone.clone())].into(),
            dir: None,
        };
        let ws = choose(&run, &c).unwrap();
        let path = ws.prepare(&run, &d.path().join("attempt")).unwrap();
        assert_eq!(std::fs::read_to_string(path.join("README")).unwrap(), "hi");
        ws.remove(&path);
        assert!(!path.exists());
        assert!(
            choose(
                &AgentRun {
                    workspace: Some("vm".into()),
                    ..run
                },
                &c
            )
            .is_err()
        );
    }
}
