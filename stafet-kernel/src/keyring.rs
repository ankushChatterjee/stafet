//! Loading the master keys at start. The keyring is held in memory for the
//! life of the copy and reached through `Ctx::keyring`.

use std::{io::Write, path::Path};

pub use stafet_crypto::keyring::Keyring;

use stafet_proto::ErrorCode;

use crate::{Config, Error, Result};

/// Where `STAFET_DEV` keeps its key when no file is named.
const DEV_FILE: &str = "stafet-master-key";

/// The keyring the configuration names, if any. In dev mode a missing file
/// is made, readable only by its owner.
pub(crate) fn load(config: &Config) -> Result<Option<Keyring>> {
    let path = match (&config.master_key_file, config.dev) {
        (Some(p), _) => p.clone(),
        (None, true) => DEV_FILE.into(),
        (None, false) => return Ok(None),
    };
    if config.dev && !path.exists() {
        generate(&path)?;
        tracing::warn!(file = %path.display(), "dev mode: made a master key; keep it or lose the secrets");
    }
    let text = zeroize::Zeroizing::new(std::fs::read_to_string(&path).map_err(|e| {
        Error::invalid(format!("read the master key file {}: {e}", path.display()))
    })?);
    warn_if_open(&path);
    Keyring::parse(&text)
        .map(Some)
        .map_err(|e| Error::invalid(format!("the master key file {}: {e}", path.display())))
}

/// Writes a new key file with one key, readable only by its owner. Refuses
/// to replace a file: that would lose every value sealed under it.
pub fn generate(path: &Path) -> Result<()> {
    let text = Keyring::generate_text().map_err(|e| Error::internal(e.to_string()))?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut f = opts
        .open(path)
        .map_err(|e| Error::invalid(format!("create {}: {e}", path.display())))?;
    f.write_all(text.as_bytes())
        .map_err(|e| Error::internal(format!("write {}: {e}", path.display())))
}

#[cfg(unix)]
fn warn_if_open(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = std::fs::metadata(path)
        && m.permissions().mode() & 0o077 != 0
    {
        tracing::warn!(file = %path.display(), "the master key file is readable by others; chmod 600 it");
    }
}

#[cfg(not(unix))]
fn warn_if_open(_: &Path) {}

/// The error for a feature that needs the keyring on a copy without one.
pub(crate) fn missing() -> Error {
    Error::api(
        ErrorCode::Conflict,
        "this server has no master key, so it cannot keep secrets, hooks or subscriptions",
    )
    .with_hint("start it with STAFET_MASTER_KEY_FILE naming a master key file")
}
