//! Stored logins: one JSON file per profile, readable only by its owner,
//! replaced atomically, and locked while a refresh rotates its token.

use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use stafet_proto::{Principal, api::Redacted};

use crate::error::{Error, Result};

/// What a login leaves on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<Principal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_token: Option<Redacted>,
    /// Unix seconds by this machine's clock. Only says when to refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<Redacted>,
    /// A service account's ML-DSA key (0600), when this login is one that
    /// signs in by key: no token is kept, each is got by signing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<PathBuf>,
}

/// The folder profiles live in.
#[derive(Debug, Clone)]
pub struct Profiles {
    dir: PathBuf,
}

/// Held while a profile's tokens are being rotated; dropping it unlocks.
#[derive(Debug)]
pub struct ProfileLock {
    _file: File,
}

impl Profiles {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// `$STAFET_HOME/profiles`, or `stafet/profiles` in the platform's
    /// configuration folder.
    pub fn default_location() -> Result<Self> {
        let home = match std::env::var_os("STAFET_HOME").filter(|v| !v.is_empty()) {
            Some(h) => PathBuf::from(h),
            None => dirs::config_dir()
                .ok_or_else(|| Error::config("no configuration folder; set STAFET_HOME"))?
                .join("stafet"),
        };
        Ok(Self::new(home.join("profiles")))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str) -> Result<PathBuf> {
        check_name(name)?;
        Ok(self.dir.join(format!("{name}.json")))
    }

    pub fn load(&self, name: &str) -> Result<Option<Profile>> {
        let p = self.path(name)?;
        match fs::read(&p) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|e| Error::config(format!("profile {}: {e}", p.display()))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes a temporary file with mode 0600, syncs it, and renames it
    /// over the old one, so a reader sees the old profile or the new one.
    pub fn save(&self, name: &str, profile: &Profile) -> Result<()> {
        let path = self.path(name)?;
        self.make_dir()?;
        let tmp = self
            .dir
            .join(format!(".{name}.json.{:016x}", fastrand::u64(..)));
        let body = serde_json::to_vec_pretty(profile)
            .map_err(|e| Error::config(format!("cannot encode the profile: {e}")))?;
        let write = || -> std::io::Result<()> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(&body)?;
            f.sync_all()?;
            fs::rename(&tmp, &path)?;
            File::open(&self.dir)?.sync_all()
        };
        write().inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })?;
        Ok(())
    }

    pub fn remove(&self, name: &str) -> Result<()> {
        match fs::remove_file(self.path(name)?) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Waits for the profile's lock, which other processes take too.
    pub fn lock(&self, name: &str) -> Result<ProfileLock> {
        check_name(name)?;
        self.make_dir()?;
        let f = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(self.dir.join(format!(".{name}.lock")))?;
        f.lock()?;
        Ok(ProfileLock { _file: f })
    }

    fn make_dir(&self) -> Result<()> {
        fs::create_dir_all(&self.dir)?;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        Ok(())
    }
}

fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if ok {
        Ok(())
    } else {
        Err(Error::config(format!(
            "profile name {name:?}: use letters, digits, '-', '_' and '.'"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Profile {
        Profile {
            url: "https://board.example.com".into(),
            principal: Some("user:ada".parse().unwrap()),
            access_token: Some(Redacted::new("stf_a_x")),
            access_expires_at: Some(1),
            refresh_token: Some(Redacted::new("stf_r_y")),
            key_file: None,
        }
    }

    #[test]
    fn saves_private_and_atomic() {
        let d = tempfile::tempdir().unwrap();
        let ps = Profiles::new(d.path().join("profiles"));
        assert_eq!(ps.load("default").unwrap(), None);
        ps.save("default", &sample()).unwrap();
        let meta = fs::metadata(ps.dir().join("default.json")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let dir = fs::metadata(ps.dir()).unwrap();
        assert_eq!(dir.permissions().mode() & 0o777, 0o700);
        assert_eq!(ps.load("default").unwrap(), Some(sample()));
        let left: Vec<_> = fs::read_dir(ps.dir())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["default.json"], "no temporary file is left");
        ps.remove("default").unwrap();
        assert_eq!(ps.load("default").unwrap(), None);
    }

    #[test]
    fn refuses_names_that_leave_the_folder() {
        let ps = Profiles::new("/tmp/x");
        for bad in ["", "../x", "a/b", ".hidden"] {
            assert!(ps.load(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn debug_hides_tokens() {
        let s = format!("{:?}", sample());
        assert!(!s.contains("stf_a_x") && !s.contains("stf_r_y"), "{s}");
    }
}
