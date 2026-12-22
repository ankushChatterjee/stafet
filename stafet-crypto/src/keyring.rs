//! The master keys a server holds, as read from `STAFET_MASTER_KEY_FILE`.
//! The first key seals; any key opens what it sealed. Rotating is then:
//! put a new key first, restart, rewrap, and drop the old line.
//!
//! The file is text: one key per line, base64url of 32 bytes, `#` for
//! comments. It is never in the database.

use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

use crate::{
    Error,
    envelope::{self, MasterKey},
};

pub struct Keyring {
    keys: Vec<MasterKey>,
}

impl Keyring {
    /// Parses the file's text. At least one key; no key twice.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let mut keys: Vec<MasterKey> = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bytes = Zeroizing::new(
                URL_SAFE_NO_PAD
                    .decode(line)
                    .map_err(|_| Error::invalid("a master key line is base64url of 32 bytes"))?,
            );
            let key = MasterKey::from_bytes(&bytes)?;
            if keys.iter().any(|k| k.id() == key.id()) {
                return Err(Error::invalid("the same master key is listed twice"));
            }
            keys.push(key);
        }
        if keys.is_empty() {
            return Err(Error::invalid("the master key file holds no key"));
        }
        Ok(Self { keys })
    }

    /// A new file's text: one fresh key.
    pub fn generate_text() -> Result<Zeroizing<String>, Error> {
        let key = MasterKey::generate()?;
        let mut s = Zeroizing::new(String::from(
            "# Stafet master key. Lose it and every stored secret is gone.\n",
        ));
        URL_SAFE_NO_PAD.encode_string(key.expose(), &mut s);
        s.push('\n');
        Ok(s)
    }

    /// The key new values are sealed with.
    pub fn current(&self) -> &MasterKey {
        &self.keys[0]
    }

    /// Every key, the current one first.
    pub fn all(&self) -> &[MasterKey] {
        &self.keys
    }

    pub fn seal(&self, context: &[u8], plaintext: &[u8]) -> Result<String, Error> {
        envelope::seal(self.current(), context, plaintext)
    }

    /// Opens a value sealed by any key in the ring.
    pub fn open(&self, context: &[u8], stored: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
        envelope::open(self.find(stored)?, context, stored)
    }

    /// The value under the current key, or `None` if it already is.
    pub fn rewrap(&self, context: &[u8], stored: &str) -> Result<Option<String>, Error> {
        let old = self.find(stored)?;
        if old.id() == self.current().id() {
            return Ok(None);
        }
        envelope::rewrap(old, self.current(), context, stored).map(Some)
    }

    /// Whether this ring has the key `stored` was sealed with.
    pub fn holds(&self, stored: &str) -> bool {
        self.find(stored).is_ok()
    }

    fn find(&self, stored: &str) -> Result<&MasterKey, Error> {
        let id = envelope::master_key_id(stored)?;
        self.keys
            .iter()
            .find(|k| k.id() == id)
            .ok_or_else(|| Error::invalid(format!("no master key {id} in the keyring")))
    }
}

impl fmt::Debug for Keyring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ids: Vec<&str> = self.keys.iter().map(MasterKey::id).collect();
        write!(f, "Keyring({ids:?})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_opens_old_and_seals_new() {
        let old = Keyring::parse(&Keyring::generate_text().unwrap()).unwrap();
        let sealed = old.seal(b"ctx", b"value").unwrap();
        let new_text = Keyring::generate_text().unwrap();
        let both = format!(
            "{}\n{}",
            new_text.as_str(),
            Keyring::generate_text().unwrap().as_str()
        );
        assert!(Keyring::parse(&both).is_ok());
        let old_line = URL_SAFE_NO_PAD.encode(old.current().expose());
        let ring = Keyring::parse(&format!("{}{old_line}\n", new_text.as_str())).unwrap();
        assert_eq!(&ring.open(b"ctx", &sealed).unwrap()[..], b"value");
        let moved = ring.rewrap(b"ctx", &sealed).unwrap().unwrap();
        assert!(ring.rewrap(b"ctx", &moved).unwrap().is_none());
        let only_new = Keyring::parse(&new_text).unwrap();
        assert_eq!(&only_new.open(b"ctx", &moved).unwrap()[..], b"value");
        assert!(only_new.open(b"ctx", &sealed).is_err());
        assert!(!only_new.holds(&sealed) && ring.holds(&sealed));
        assert!(!format!("{ring:?}").contains(&old_line));
    }

    #[test]
    fn refuses_empty_and_duplicates() {
        assert!(Keyring::parse("# nothing\n").is_err());
        let t = Keyring::generate_text().unwrap();
        assert!(Keyring::parse(&format!("{}{}", t.as_str(), t.as_str())).is_err());
        assert!(Keyring::parse("not base64!").is_err());
    }
}
