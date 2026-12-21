//! The state folder: `$STAFET_HOME`, or `stafet` in the platform's
//! configuration folder. Logins are in `profiles/` (the client's), the
//! attempt tokens of claims made here in `claims/`, a dev server's key and
//! invite in `dev/`, a service account's keys in `keys/`, and runners'
//! folders in `runners/`. Every folder is 0700 and
//! every file with a token or key in it 0600.

use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stafet_client::Profiles;
use stafet_proto::{Id, Principal, api::Redacted};

use crate::fail::{Fail, Result};

pub fn home() -> Result<PathBuf> {
    let profiles = Profiles::default_location().map_err(|e| Fail::misuse(e.to_string()))?;
    Ok(profiles
        .dir()
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf))
}

/// `dir` under the state folder, made private.
pub fn private_dir(dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir.to_path_buf())
}

/// Writes `body` to `path` with mode 0600, through a temporary file, so a
/// reader sees the old contents or the new.
pub fn write_private(path: &Path, body: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(
        ".{}.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("f"),
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        let _ = fs::remove_file(&tmp);
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(body)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(())
}

/// A claim made by `stafet task claim`, kept so holder commands can act
/// on it without the token ever being shown.
#[derive(Serialize, Deserialize)]
pub struct Claim {
    pub url: String,
    pub task: Id,
    pub agent: Principal,
    pub token: Redacted,
}

fn claims_dir() -> Result<PathBuf> {
    private_dir(&home()?.join("claims"))
}

impl Claim {
    pub fn save(&self) -> Result<()> {
        let body = serde_json::to_vec(self).map_err(|e| Fail::error("io", e.to_string()))?;
        write_private(&claims_dir()?.join(format!("{}.json", self.task)), &body)
    }

    pub fn load(task: &Id) -> Result<Option<Claim>> {
        let p = home()?.join("claims").join(format!("{task}.json"));
        match fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| Fail::error("io", format!("{}: {e}", p.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Every claim kept here.
    pub fn all() -> Vec<Claim> {
        let Ok(d) = home().map(|h| h.join("claims")) else {
            return vec![];
        };
        let Ok(rd) = fs::read_dir(d) else {
            return vec![];
        };
        rd.flatten()
            .filter_map(|e| fs::read(e.path()).ok())
            .filter_map(|b| serde_json::from_slice(&b).ok())
            .collect()
    }

    /// Forgets the claim once it has ended.
    pub fn forget(task: &Id) {
        if let Ok(h) = home() {
            let _ = fs::remove_file(h.join("claims").join(format!("{task}.json")));
        }
    }
}

/// A path as people write it: `~/…` under the home folder.
pub fn tilde(p: &Path) -> String {
    if let Some(h) = std::env::var_os("HOME").map(PathBuf::from)
        && let Ok(rest) = p.strip_prefix(&h)
    {
        return format!("~/{}", rest.display());
    }
    p.display().to_string()
}
