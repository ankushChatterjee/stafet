//! The agent's folder at its pin. Whatever the source, the folder handed
//! to the agent hashes to the pin's SHA-256, or the attempt does not start.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use stafet_proto::AgentSource;

use crate::error::{Error, Result, git_is_away};

pub trait PackageSource: Send + Sync {
    /// The folder for `pin`, checked. `cache` is the runner's to use.
    fn fetch(&self, pin: &AgentSource, cache: &Path) -> Result<PathBuf>;
}

/// A clone at the pinned commit, kept by the tree's SHA-256 so the next
/// attempt at the same pin does not fetch again.
#[derive(Debug, Default)]
pub struct GitSource;

impl PackageSource for GitSource {
    fn fetch(&self, pin: &AgentSource, cache: &Path) -> Result<PathBuf> {
        if !(pin.commit.len() == 40 || pin.commit.len() == 64)
            || !pin.commit.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Package(format!(
                "{:?} is not a full commit",
                pin.commit
            )));
        }
        let checkout = cache.join("packages").join(&pin.sha256);
        let dir = checkout.join(&pin.path);
        if dir.is_dir() && verify(&dir, pin).is_ok() {
            return Ok(dir);
        }
        let tmp = cache
            .join("packages")
            .join(format!(".{}.{:08x}", pin.sha256, fastrand::u32(..)));
        std::fs::create_dir_all(&tmp)?;
        let fetched = (|| {
            git(&tmp, &["init", "-q"])?;
            git(
                &tmp,
                &["fetch", "-q", "--depth", "1", "--", &pin.repo, &pin.commit],
            )?;
            git(&tmp, &["checkout", "-q", "--detach", "FETCH_HEAD"])?;
            let head = git(&tmp, &["rev-parse", "HEAD"])?;
            if head != pin.commit {
                return Err(Error::Package(format!(
                    "fetched {head}, not the pinned {}",
                    pin.commit
                )));
            }
            verify(&tmp.join(&pin.path), pin)
        })();
        if let Err(e) = fetched {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        let _ = std::fs::remove_dir_all(&checkout);
        std::fs::rename(&tmp, &checkout)?;
        Ok(dir)
    }
}

fn verify(dir: &Path, pin: &AgentSource) -> Result<()> {
    if pin.path.split('/').any(|s| s == "..") || Path::new(&pin.path).is_absolute() {
        return Err(Error::Package(format!(
            "path {:?} leaves the repo",
            pin.path
        )));
    }
    let got = stafet_crypto::tree::hash_tree(dir)
        .map_err(|e| Error::Package(format!("{}: {e}", dir.display())))?;
    if got != pin.sha256 {
        return Err(Error::Package(format!(
            "{} hashes to {got}, not the pinned {}",
            dir.display(),
            pin.sha256
        )));
    }
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| Error::Package(format!("git: {e}")))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        let text = format!("git {}: {}", args.first().unwrap_or(&""), said.trim());
        return Err(if git_is_away(&said) {
            Error::Away(text)
        } else {
            Error::Package(text)
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (tempfile::TempDir, AgentSource) {
        let d = tempfile::tempdir().unwrap();
        let agent = d.path().join("agents/fixer");
        std::fs::create_dir_all(&agent).unwrap();
        std::fs::write(agent.join("agent.yaml"), "name: fixer\n").unwrap();
        let g = |a: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(d.path())
                .args(a)
                .output()
                .unwrap();
            assert!(ok.status.success(), "{a:?}");
            String::from_utf8_lossy(&ok.stdout).trim().to_owned()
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
        let pin = AgentSource {
            repo: d.path().display().to_string(),
            commit: g(&["rev-parse", "HEAD"]),
            path: "agents/fixer".into(),
            sha256: stafet_crypto::tree::hash_tree(&agent).unwrap(),
        };
        (d, pin)
    }

    #[test]
    fn git_fetches_the_pin_and_checks_it() {
        let (_repo, pin) = repo();
        let cache = tempfile::tempdir().unwrap();
        let dir = GitSource.fetch(&pin, cache.path()).unwrap();
        assert!(dir.join("agent.yaml").is_file());
        // Again, from the cache.
        assert_eq!(GitSource.fetch(&pin, cache.path()).unwrap(), dir);

        let wrong = AgentSource {
            sha256: "0".repeat(64),
            ..pin.clone()
        };
        let other = tempfile::tempdir().unwrap();
        let err = GitSource.fetch(&wrong, other.path()).unwrap_err();
        assert!(err.to_string().contains("not the pinned"), "{err}");
        let short = AgentSource {
            commit: "abc".into(),
            ..pin.clone()
        };
        assert!(GitSource.fetch(&short, other.path()).is_err());
        let escape = AgentSource {
            path: "../x".into(),
            ..pin
        };
        assert!(GitSource.fetch(&escape, other.path()).is_err());
    }
}
