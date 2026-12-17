//! Envelope encryption for values at rest (`docs/07_secrets.md`).
//!
//! Each value gets its own AES-256-GCM key. That key is encrypted
//! ("wrapped") by the master key, which lives outside the database. The
//! additional data binds a caller-given context (a secret's name and
//! version), so a row copied over another fails to open. The stored form
//! names its algorithm and version, and the master key it was wrapped by:
//!
//! ```text
//! aes-256-gcm.v1.<master key id>.<wrapped key>.<value>
//! ```
//!
//! Both parts are base64url of nonce, ciphertext and tag. Changing the
//! master key rewraps the small per-value keys and leaves the values as
//! they are.

use std::fmt;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

use crate::{Error, hex, random, sha256};

const ALG: &str = "aes-256-gcm";
const VERSION: &str = "v1";
const WRAP_DOMAIN: &[u8] = b"stafet-envelope-key-v1\n";
const VALUE_DOMAIN: &[u8] = b"stafet-envelope-value-v1\n";

/// The key that wraps every per-value key. Zeroized on drop.
pub struct MasterKey {
    key: Zeroizing<[u8; 32]>,
    id: String,
}

impl MasterKey {
    /// From 32 bytes, as read from `STAFET_MASTER_KEY_FILE`.
    pub fn from_bytes(b: &[u8]) -> Result<Self, Error> {
        let key: [u8; 32] = b
            .try_into()
            .map_err(|_| Error::invalid("a master key is 32 bytes"))?;
        // A key's ID is a hash of it, so a value says which key it needs
        // without the database holding anything about the key.
        let mut input = Zeroizing::new(b"stafet-master-key-id-v1\n".to_vec());
        input.extend_from_slice(&key);
        let id = hex(&sha256(&input)[..8]);
        Ok(Self {
            key: Zeroizing::new(key),
            id,
        })
    }

    pub fn generate() -> Result<Self, Error> {
        Self::from_bytes(Zeroizing::new(random::<32>()?).as_slice())
    }

    /// Sixteen hex digits that name this key in a stored value.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The key itself, to write to its file once.
    pub fn expose(&self) -> &[u8; 32] {
        &self.key
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MasterKey({})", self.id)
    }
}

/// Encrypts `plaintext` under a fresh key wrapped by `master`. `context`
/// must be given again to open it.
pub fn seal(master: &MasterKey, context: &[u8], plaintext: &[u8]) -> Result<String, Error> {
    let dek = Zeroizing::new(random::<32>()?);
    let wrapped = encrypt(&master.key[..], &aad(WRAP_DOMAIN, context), &dek[..])?;
    let value = encrypt(&dek[..], &aad(VALUE_DOMAIN, context), plaintext)?;
    Ok(format!(
        "{ALG}.{VERSION}.{}.{}.{}",
        master.id,
        URL_SAFE_NO_PAD.encode(wrapped),
        URL_SAFE_NO_PAD.encode(value)
    ))
}

/// Decrypts a value sealed with `master` for `context`.
pub fn open(master: &MasterKey, context: &[u8], stored: &str) -> Result<Zeroizing<Vec<u8>>, Error> {
    let parts = Parts::parse(stored, master)?;
    let dek = unwrap_key(master, context, &parts.wrapped)?;
    decrypt(&dek[..], &aad(VALUE_DOMAIN, context), &parts.value)
}

/// The same value under `new`: only its key is decrypted and encrypted again.
pub fn rewrap(
    old: &MasterKey,
    new: &MasterKey,
    context: &[u8],
    stored: &str,
) -> Result<String, Error> {
    let parts = Parts::parse(stored, old)?;
    let dek = unwrap_key(old, context, &parts.wrapped)?;
    let wrapped = encrypt(&new.key[..], &aad(WRAP_DOMAIN, context), &dek[..])?;
    Ok(format!(
        "{ALG}.{VERSION}.{}.{}.{}",
        new.id,
        URL_SAFE_NO_PAD.encode(wrapped),
        URL_SAFE_NO_PAD.encode(&parts.value)
    ))
}

/// The ID of the master key a stored value needs, to pick it during a
/// rotation.
pub fn master_key_id(stored: &str) -> Result<&str, Error> {
    let mut it = stored.splitn(4, '.');
    match (it.next(), it.next(), it.next()) {
        (Some(ALG), Some(VERSION), Some(id)) => Ok(id),
        _ => Err(Error::invalid("not a sealed value")),
    }
}

struct Parts {
    wrapped: Vec<u8>,
    value: Vec<u8>,
}

impl Parts {
    fn parse(stored: &str, master: &MasterKey) -> Result<Self, Error> {
        let p: Vec<&str> = stored.split('.').collect();
        let [alg, version, id, wrapped, value] = p[..] else {
            return Err(Error::invalid("not a sealed value"));
        };
        if alg != ALG || version != VERSION {
            return Err(Error::invalid(format!(
                "sealed with {alg} {version}; this build reads {ALG} {VERSION}"
            )));
        }
        if id != master.id {
            return Err(Error::invalid(format!(
                "sealed under master key {id}, not {}",
                master.id
            )));
        }
        let d = |s: &str| {
            URL_SAFE_NO_PAD
                .decode(s)
                .map_err(|_| Error::invalid("a sealed value's parts are base64url"))
        };
        Ok(Self {
            wrapped: d(wrapped)?,
            value: d(value)?,
        })
    }
}

fn unwrap_key(
    master: &MasterKey,
    context: &[u8],
    wrapped: &[u8],
) -> Result<Zeroizing<Vec<u8>>, Error> {
    let dek = decrypt(&master.key[..], &aad(WRAP_DOMAIN, context), wrapped)?;
    if dek.len() != 32 {
        return Err(Error::Verify);
    }
    Ok(dek)
}

fn aad(domain: &[u8], context: &[u8]) -> Vec<u8> {
    [domain, context].concat()
}

/// nonce || ciphertext || tag, with a random nonce. Each per-value key
/// encrypts once; the master key's random nonces are safe far past the
/// number of secrets a board holds.
fn encrypt(key: &[u8], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, Error> {
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key)?);
    let nonce = random::<NONCE_LEN>()?;
    let mut buf = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce),
        Aad::from(aad),
        &mut buf,
    )?;
    let mut out = nonce.to_vec();
    out.extend_from_slice(&buf);
    Ok(out)
}

fn decrypt(key: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    if sealed.len() < NONCE_LEN + AES_256_GCM.tag_len() {
        return Err(Error::Verify);
    }
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key)?);
    let (nonce, ct) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| Error::Verify)?;
    let mut buf = Zeroizing::new(ct.to_vec());
    let n = key
        .open_in_place(nonce, Aad::from(aad), &mut buf)
        .map_err(|_| Error::Verify)?
        .len();
    buf.truncate(n);
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: &[u8] = b"secret:GITHUB_TOKEN:3";

    #[test]
    fn seals_and_opens() {
        let m = MasterKey::generate().unwrap();
        let s = seal(&m, CTX, b"ghp_value").unwrap();
        assert!(s.starts_with(&format!("aes-256-gcm.v1.{}.", m.id())));
        assert!(!s.contains("ghp_value"));
        assert_eq!(&open(&m, CTX, &s).unwrap()[..], b"ghp_value");
        assert_eq!(master_key_id(&s).unwrap(), m.id());
        // Sealing twice gives different text: fresh key and nonces.
        assert_ne!(seal(&m, CTX, b"ghp_value").unwrap(), s);
    }

    #[test]
    fn a_row_moved_to_another_context_does_not_open() {
        let m = MasterKey::generate().unwrap();
        let s = seal(&m, CTX, b"v").unwrap();
        assert_eq!(open(&m, b"secret:GITHUB_TOKEN:4", &s), Err(Error::Verify));
        assert_eq!(open(&m, b"secret:OTHER:3", &s), Err(Error::Verify));
    }

    #[test]
    fn tampering_fails() {
        let m = MasterKey::generate().unwrap();
        let s = seal(&m, CTX, b"value").unwrap();
        let parts: Vec<&str> = s.split('.').collect();
        for i in [3, 4] {
            let mut b = URL_SAFE_NO_PAD.decode(parts[i]).unwrap();
            let last = b.len() - 1;
            b[last] ^= 1;
            let mut p = parts.clone();
            let enc = URL_SAFE_NO_PAD.encode(&b);
            p[i] = &enc;
            assert_eq!(open(&m, CTX, &p.join(".")), Err(Error::Verify), "part {i}");
        }
        // Swapping the value from another seal, under the same context.
        let other = seal(&m, CTX, b"other").unwrap();
        let mixed = format!(
            "{}.{}",
            parts[..4].join("."),
            other.split('.').nth(4).unwrap()
        );
        assert_eq!(open(&m, CTX, &mixed), Err(Error::Verify));
        assert!(open(&m, CTX, "aes-256-gcm.v2.x.y.z").is_err());
        assert!(open(&m, CTX, "nonsense").is_err());
    }

    #[test]
    fn rewrap_changes_the_master_key_only() {
        let old = MasterKey::generate().unwrap();
        let new = MasterKey::generate().unwrap();
        let s = seal(&old, CTX, b"value").unwrap();
        let r = rewrap(&old, &new, CTX, &s).unwrap();
        assert_eq!(
            r.split('.').nth(4),
            s.split('.').nth(4),
            "the value is untouched"
        );
        assert_eq!(&open(&new, CTX, &r).unwrap()[..], b"value");
        assert!(open(&old, CTX, &r).is_err());
        assert!(open(&new, CTX, &s).is_err());
    }

    #[test]
    fn master_keys_are_32_bytes_and_hidden() {
        assert!(MasterKey::from_bytes(&[0; 31]).is_err());
        let m = MasterKey::from_bytes(&[9; 32]).unwrap();
        assert_eq!(MasterKey::from_bytes(&[9; 32]).unwrap().id(), m.id());
        assert_eq!(format!("{m:?}"), format!("MasterKey({})", m.id()));
    }
}
