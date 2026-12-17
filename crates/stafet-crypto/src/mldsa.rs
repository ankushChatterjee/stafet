//! ML-DSA-65 (FIPS 204) keys for runners and agents, and the payloads they
//! sign. A key is stored as its 32-byte seed, which is all FIPS 204 needs
//! to rebuild it.

use std::fmt;

use aws_lc_rs::signature::{
    KeyPair, ML_DSA_65, ML_DSA_65_SIGNING, PqdsaKeyPair, UnparsedPublicKey,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

use crate::Error;

/// The algorithm's name, as JOSE and the stored forms spell it.
pub const ALG: &str = "ML-DSA-65";
/// Bytes in a public key.
pub const PUBLIC_KEY_LEN: usize = 1952;
/// Bytes in a signature.
pub const SIGNATURE_LEN: usize = 3309;
const SEED_LEN: usize = 32;
/// The stored form of a key: this, then the seed in base64url.
const STORED_PREFIX: &str = "ml-dsa-65.seed.";

/// A signing key. `Debug` shows only the algorithm.
pub struct SigningKey {
    pair: PqdsaKeyPair,
}

impl SigningKey {
    pub fn generate() -> Result<Self, Error> {
        Ok(Self {
            pair: PqdsaKeyPair::generate(&ML_DSA_65_SIGNING)?,
        })
    }

    pub fn from_seed(seed: &[u8]) -> Result<Self, Error> {
        if seed.len() != SEED_LEN {
            return Err(Error::invalid("an ML-DSA-65 seed is 32 bytes"));
        }
        let pair = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, seed).map_err(|_| Error::Crypto)?;
        Ok(Self { pair })
    }

    /// The text to keep on disk, naming its algorithm.
    pub fn to_stored(&self) -> Result<Zeroizing<String>, Error> {
        let seed = self.pair.seed()?;
        let mut s = Zeroizing::new(String::from(STORED_PREFIX));
        URL_SAFE_NO_PAD.encode_string(seed.as_ref(), &mut s);
        Ok(s)
    }

    pub fn from_stored(s: &str) -> Result<Self, Error> {
        let b64 = s
            .trim()
            .strip_prefix(STORED_PREFIX)
            .ok_or_else(|| Error::invalid("not a stored ML-DSA-65 key"))?;
        let seed = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(b64)
                .map_err(|_| Error::invalid("a stored key's seed is not base64url"))?,
        );
        Self::from_seed(&seed)
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey(self.pair.public_key().as_ref().to_vec())
    }

    pub fn sign(&self, payload: &Payload) -> Result<Vec<u8>, Error> {
        let mut sig = vec![0u8; SIGNATURE_LEN];
        let n = self.pair.sign(payload.as_bytes(), &mut sig)?;
        sig.truncate(n);
        Ok(sig)
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SigningKey({ALG})")
    }
}

/// A public key, as its raw FIPS 204 encoding.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKey(Vec<u8>);

impl PublicKey {
    pub fn from_bytes(b: &[u8]) -> Result<Self, Error> {
        if b.len() != PUBLIC_KEY_LEN {
            return Err(Error::invalid(format!(
                "an {ALG} public key is {PUBLIC_KEY_LEN} bytes, not {}",
                b.len()
            )));
        }
        Ok(Self(b.to_vec()))
    }

    /// From the `pub` member of a JOSE key.
    pub fn from_base64url(s: &str) -> Result<Self, Error> {
        let b = URL_SAFE_NO_PAD
            .decode(s)
            .map_err(|_| Error::invalid("a public key is base64url"))?;
        Self::from_bytes(&b)
    }

    pub fn to_base64url(&self) -> String {
        URL_SAFE_NO_PAD.encode(&self.0)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn verify(&self, payload: &Payload, signature: &[u8]) -> Result<(), Error> {
        UnparsedPublicKey::new(&ML_DSA_65, &self.0)
            .verify(payload.as_bytes(), signature)
            .map_err(|_| Error::Verify)
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({ALG}, {}..)", crate::hex(&self.0[..8]))
    }
}

/// What gets signed: a domain, then fields, joined by newlines. The domain
/// keeps a signature made for one purpose from being replayed for another;
/// refusing newlines in fields keeps two field lists from joining the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Payload(String);

impl Payload {
    /// `domain` names the purpose and its version, as `stafet-release-v1`.
    pub fn new(domain: &str) -> Result<Self, Error> {
        if domain.is_empty() {
            return Err(Error::invalid("a payload's domain is empty"));
        }
        check_field(domain)?;
        Ok(Self(domain.to_owned()))
    }

    pub fn field(mut self, value: &str) -> Result<Self, Error> {
        check_field(value)?;
        self.0.push('\n');
        self.0.push_str(value);
        Ok(self)
    }

    /// A payload of `domain` and every one of `fields`.
    pub fn of(domain: &str, fields: &[&str]) -> Result<Self, Error> {
        fields
            .iter()
            .try_fold(Self::new(domain)?, |p, f| p.field(f))
    }

    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

fn check_field(v: &str) -> Result<(), Error> {
    if v.contains(['\n', '\r']) {
        return Err(Error::invalid("a signed field cannot contain a newline"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload() -> Payload {
        Payload::of(
            "stafet-release-v1",
            &[
                "https://stafet.example",
                "runner:mbp",
                "GITHUB_TOKEN",
                "msg_1",
                "4",
                "kept",
                "container",
                "n1",
            ],
        )
        .unwrap()
    }

    #[test]
    fn signs_and_verifies() {
        let k = SigningKey::generate().unwrap();
        let sig = k.sign(&payload()).unwrap();
        assert_eq!(sig.len(), SIGNATURE_LEN);
        let pk = k.public_key();
        assert_eq!(pk.as_bytes().len(), PUBLIC_KEY_LEN);
        pk.verify(&payload(), &sig).unwrap();
    }

    #[test]
    fn tampering_fails() {
        let k = SigningKey::generate().unwrap();
        let sig = k.sign(&payload()).unwrap();
        let pk = k.public_key();
        let mut flipped = sig.clone();
        flipped[100] ^= 1;
        assert_eq!(pk.verify(&payload(), &flipped), Err(Error::Verify));
        let other = Payload::of(
            "stafet-release-v1",
            &["https://stafet.example", "runner:evil"],
        )
        .unwrap();
        assert_eq!(pk.verify(&other, &sig), Err(Error::Verify));
        let domain = Payload::of("stafet-login-v1", &[]).unwrap();
        assert_eq!(pk.verify(&domain, &sig), Err(Error::Verify));
        let stranger = SigningKey::generate().unwrap().public_key();
        assert_eq!(stranger.verify(&payload(), &sig), Err(Error::Verify));
        assert_eq!(pk.verify(&payload(), &sig[..100]), Err(Error::Verify));
    }

    #[test]
    fn the_seed_is_the_key() {
        let k = SigningKey::generate().unwrap();
        let stored = k.to_stored().unwrap();
        assert!(stored.starts_with(STORED_PREFIX));
        let back = SigningKey::from_stored(&stored).unwrap();
        assert_eq!(back.public_key(), k.public_key());
        let sig = back.sign(&payload()).unwrap();
        k.public_key().verify(&payload(), &sig).unwrap();
        // The same seed always makes the same key.
        let a = SigningKey::from_seed(&[7; 32]).unwrap().public_key();
        let b = SigningKey::from_seed(&[7; 32]).unwrap().public_key();
        assert_eq!(a, b);
        assert!(SigningKey::from_seed(&[7; 31]).is_err());
        assert!(SigningKey::from_stored("ed25519.seed.AAAA").is_err());
        assert!(!format!("{k:?}").contains(&stored[STORED_PREFIX.len()..]));
    }

    #[test]
    fn fields_cannot_hold_newlines() {
        assert!(Payload::new("d").unwrap().field("a\nb").is_err());
        assert!(Payload::new("d\n").is_err());
        assert!(Payload::new("").is_err());
        let p = Payload::of("d", &["a", "b"]).unwrap();
        assert_eq!(p.as_bytes(), b"d\na\nb");
    }

    #[test]
    fn public_keys_travel_as_base64url() {
        let pk = SigningKey::generate().unwrap().public_key();
        assert_eq!(PublicKey::from_base64url(&pk.to_base64url()).unwrap(), pk);
        assert!(PublicKey::from_base64url("AAAA").is_err());
    }
}
