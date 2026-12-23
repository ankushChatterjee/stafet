//! Where an attempt works: an empty folder, a git worktree, or a folder
//! the operator named. The agent's `run.workspace` picks which.

use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, LazyLock, Mutex, PoisonError},
};

use stafet_proto::AgentRun;

use crate::{
    config::WorkspacesConfig,
    error::{Error, Result, git_is_away},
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

fn repo_of(run: &AgentRun) -> Result<&str> {
    run.runs_on
        .as_ref()
        .and_then(|r| r.repo.as_deref())
        .ok_or_else(|| Error::Workspace("a worktree needs a repo".into()))
}

impl Worktree {
    fn clone_for(&self, run: &AgentRun) -> Result<&PathBuf> {
        let repo = repo_of(run)?;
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

/// A clone of its own per attempt, for a repo this machine was never told
/// about. A bare mirror is kept in the state folder, which no agent sees,
/// and fetched before each attempt; the clone shares nothing with it, so an
/// agent can commit, and cannot spoil the next attempt's.
#[derive(Debug)]
pub struct Cloned {
    pub base: String,
    pub mirrors: PathBuf,
}

/// Slots that want one repo at once take turns to fetch it.
static FETCHING: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Mutex::default);

/// `owner/name`, or deeper: nothing that could leave the base, or be read
/// by git as an option or another transport.
fn plain(repo: &str) -> bool {
    repo.split('/').all(|s| {
        !s.is_empty()
            && !s.starts_with(['.', '-'])
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })
}

impl Workspace for Cloned {
    fn prepare(&self, run: &AgentRun, fresh: &Path) -> Result<PathBuf> {
        let repo = repo_of(run)?;
        if !plain(repo) {
            return Err(Error::Workspace(format!(
                "{repo:?} is not a repo such as acme/web"
            )));
        }
        let url = format!("{}/{repo}.git", self.base.trim_end_matches('/'));
        let mirror = self.mirrors.join(format!("{repo}.git"));
        let turn = FETCHING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(mirror.clone())
            .or_default()
            .clone();
        let _turn = turn.lock().unwrap_or_else(PoisonError::into_inner);
        if mirror.is_dir() {
            git(&[
                "-C".as_ref(),
                mirror.as_ref(),
                "fetch".as_ref(),
                "-q".as_ref(),
                "--prune".as_ref(),
            ])?;
        } else {
            // Moved into place whole: a clone cut short is not taken for one.
            let part = mirror.with_extension(format!("{:08x}", fastrand::u32(..)));
            if let Some(up) = mirror.parent() {
                std::fs::create_dir_all(up)?;
            }
            let made = git(&[
                "clone".as_ref(),
                "-q".as_ref(),
                "--mirror".as_ref(),
                "--".as_ref(),
                url.as_ref(),
                part.as_ref(),
            ]);
            if let Err(e) = made {
                let _ = std::fs::remove_dir_all(&part);
                return Err(e);
            }
            std::fs::rename(&part, &mirror)?;
        }
        git(&[
            "clone".as_ref(),
            "-q".as_ref(),
            "--no-hardlinks".as_ref(),
            "--".as_ref(),
            mirror.as_ref(),
            fresh.as_ref(),
        ])?;
        git(&[
            "-C".as_ref(),
            fresh.as_ref(),
            "remote".as_ref(),
            "set-url".as_ref(),
            "origin".as_ref(),
            url.as_ref(),
        ])?;
        Ok(fresh.to_path_buf())
    }

    fn remove(&self, path: &Path) {
        let _ = std::fs::remove_dir_all(path);
    }
}

fn git(args: &[&OsStr]) -> Result<()> {
    let out = Command::new("git")
        .args(args)
        // It fails rather than ask for a password nobody is there to give.
        .env("GIT_TERMINAL_PROMPT", "0")
        // Its words are read below.
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Workspace(format!("git: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let text = format!("git: {}", said.trim());
    Err(if git_is_away(&said) {
        Error::Away(text)
    } else {
        Error::Workspace(text)
    })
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
/// or `dir`. `state` is the runner's own folder.
pub fn choose(run: &AgentRun, c: &WorkspacesConfig, state: &Path) -> Result<Box<dyn Workspace>> {
    match run.workspace.as_deref().unwrap_or("none") {
        "none" => Ok(Box::new(Empty)),
        "worktree" => Ok(match &c.git_base {
            Some(base) if !c.repos.contains_key(repo_of(run)?) => Box::new(Cloned {
                base: base.clone(),
                mirrors: state.join("repos"),
            }),
            _ => Box::new(Worktree {
                repos: c.repos.clone(),
            }),
        }),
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
            ..Default::default()
        };
        let ws = choose(&run, &c, d.path()).unwrap();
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
                &c,
                d.path()
            )
            .is_err()
        );
    }

    #[test]
    fn a_repo_the_machine_was_not_told_about_is_cloned_fresh_each_time() {
        let d = tempfile::tempdir().unwrap();
        let origin = d.path().join("host/acme/web.git");
        std::fs::create_dir_all(&origin).unwrap();
        let g = |at: &Path, a: &[&str]| {
            let id = ["-c", "user.email=a@b", "-c", "user.name=a"];
            let mut c = Command::new("git");
            let out = c.arg("-C").arg(at).args(id).args(a).output().unwrap();
            assert!(out.status.success(), "{a:?} {out:?}");
        };
        let commit = |text: &str| {
            std::fs::write(origin.join("README"), text).unwrap();
            g(&origin, &["add", "."]);
            g(&origin, &["commit", "-qm", text]);
        };
        g(&origin, &["init", "-q"]);
        commit("one");
        let run = |repo: &str| AgentRun {
            workspace: Some("worktree".into()),
            runs_on: Some(RunsOn {
                repo: Some(repo.into()),
                pool: None,
            }),
            ..Default::default()
        };
        let c = WorkspacesConfig {
            git_base: Some(format!("{}/", d.path().join("host").display())),
            ..Default::default()
        };
        let state = d.path().join("state");
        let prepare = |repo: &str, at: &str| {
            let r = run(repo);
            choose(&r, &c, &state)
                .unwrap()
                .prepare(&r, &d.path().join(at))
        };
        // Two slots at once, with no mirror yet.
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(|| prepare("acme/web", "a"));
            let b = s.spawn(|| prepare("acme/web", "b"));
            (a.join().unwrap().unwrap(), b.join().unwrap().unwrap())
        });
        // What one attempt commits reaches neither its neighbour nor the next.
        std::fs::write(a.join("README"), "mine").unwrap();
        g(&a, &["commit", "-qam", "mine"]);
        assert_eq!(std::fs::read_to_string(b.join("README")).unwrap(), "one");
        commit("two");
        let next = prepare("acme/web", "next").unwrap();
        assert_eq!(std::fs::read_to_string(next.join("README")).unwrap(), "two");

        for bad in [
            "../x",
            "acme/../../x",
            "-u/x",
            "ext::sh -c x",
            "/etc",
            "a//b",
            "",
        ] {
            assert!(prepare(bad, "bad").is_err(), "{bad}");
        }
        assert!(prepare("acme/none", "none").is_err());
        assert_eq!(
            std::fs::read_dir(state.join("repos/acme")).unwrap().count(),
            1
        );
    }
}
