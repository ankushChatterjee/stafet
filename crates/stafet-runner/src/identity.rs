//! The runner's key: made once, kept in its state folder readable only by
//! the runner's user, and enrolled with the board by a person.

use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::Path,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use stafet_client::Client;
use stafet_crypto::mldsa::{ALG, SigningKey};
use stafet_proto::{
    Labels,
    api::identity::{PublicJwk, Runner, RunnerRequest},
};

use crate::error::{Error, Result};

const KEY_FILE: &str = "runner.key";

/// The key in `state_dir`, made on first use.
pub fn load_or_create_key(state_dir: &Path) -> Result<SigningKey> {
    fs::create_dir_all(state_dir)?;
    fs::set_permissions(state_dir, fs::Permissions::from_mode(0o700))?;
    let path = state_dir.join(KEY_FILE);
    match fs::read_to_string(&path) {
        Ok(s) => SigningKey::from_stored(&s)
            .map_err(|e| Error::config(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let key = SigningKey::generate().map_err(|e| Error::config(e.to_string()))?;
            let stored = key.to_stored().map_err(|e| Error::config(e.to_string()))?;
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            f.write_all(stored.as_bytes())?;
            f.sync_all()?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

/// The public key in its JOSE form.
pub fn public_jwk(key: &SigningKey) -> PublicJwk {
    PublicJwk {
        kty: "AKP".into(),
        alg: ALG.into(),
        public: URL_SAFE_NO_PAD.encode(key.public_key().as_bytes()),
    }
}

/// Registers the key under the person `user` signs in as.
pub async fn enroll(
    user: &Client,
    name: &str,
    key: &SigningKey,
    labels: Labels,
    pools: Vec<String>,
) -> Result<Runner> {
    let req = RunnerRequest {
        name: name.into(),
        public_key: public_jwk(key),
        labels,
        pools,
    };
    Ok(user.runners().register(&req).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_made_once_and_kept_private() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("state");
        let a = load_or_create_key(&state).unwrap();
        let b = load_or_create_key(&state).unwrap();
        assert_eq!(a.public_key().as_bytes(), b.public_key().as_bytes());
        let mode = fs::metadata(state.join(KEY_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!format!("{a:?}").contains("seed"));
    }
}
