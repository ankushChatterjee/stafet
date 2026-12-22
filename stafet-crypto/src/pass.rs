//! What the credential store (OpenBao) and the board share, all of it
//! derived from the master key, so an install keeps one key: the key that
//! unlocks the store, and the Ed25519 key that signs passes. A pass is a
//! JWT the store takes for one credential, for a minute. Ed25519 and not
//! ML-DSA because the store's verifier has no post-quantum algorithm.

use aws_lc_rs::{
    hkdf::{HKDF_SHA256, Salt},
    signature::{Ed25519KeyPair, KeyPair},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use zeroize::Zeroizing;

use crate::{Error, envelope::MasterKey};

/// The DER header of an Ed25519 public key (RFC 8410).
const SPKI: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

fn derive(master: &MasterKey, label: &[u8]) -> Result<Zeroizing<[u8; 32]>, Error> {
    let mut out = Zeroizing::new([0u8; 32]);
    Salt::new(HKDF_SHA256, b"stafet-credential-store-v1")
        .extract(master.expose())
        .expand(&[label], HKDF_SHA256)?
        .fill(&mut out[..])?;
    Ok(out)
}

/// The key the store seals its storage with, in base64.
pub fn seal_key(master: &MasterKey) -> Result<Zeroizing<String>, Error> {
    Ok(Zeroizing::new(
        STANDARD.encode(&derive(master, b"seal")?[..]),
    ))
}

/// Signs passes.
pub struct Signer(Ed25519KeyPair);

impl Signer {
    pub fn new(master: &MasterKey) -> Result<Self, Error> {
        Ed25519KeyPair::from_seed_unchecked(&derive(master, b"pass")?[..])
            .map(Self)
            .map_err(|_| Error::Crypto)
    }

    /// The public key, as the store is told it.
    pub fn public_pem(&self) -> String {
        let mut der = SPKI.to_vec();
        der.extend_from_slice(self.0.public_key().as_ref());
        format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            STANDARD.encode(der)
        )
    }

    /// `claims` (a JSON object) as a signed JWT.
    pub fn sign(&self, claims: &str) -> Zeroizing<String> {
        let head = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"JWT"}"#);
        let body = format!("{head}.{}", URL_SAFE_NO_PAD.encode(claims));
        let sig = URL_SAFE_NO_PAD.encode(self.0.sign(body.as_bytes()));
        Zeroizing::new(format!("{body}.{sig}"))
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};

    use super::*;

    #[test]
    fn keys_are_stable_and_apart() {
        let a = MasterKey::from_bytes(&[7; 32]).unwrap();
        let b = MasterKey::from_bytes(&[8; 32]).unwrap();
        assert_eq!(*seal_key(&a).unwrap(), *seal_key(&a).unwrap());
        assert_ne!(*seal_key(&a).unwrap(), *seal_key(&b).unwrap());
        assert_ne!(
            derive(&a, b"seal").unwrap()[..],
            derive(&a, b"pass").unwrap()[..]
        );
        assert_ne!(derive(&a, b"seal").unwrap()[..], a.expose()[..]);
        let s = Signer::new(&a).unwrap();
        let t = s.sign("{}");
        let (body, sig) = t.rsplit_once('.').unwrap();
        let key = UnparsedPublicKey::new(&ED25519, s.0.public_key().as_ref());
        let sig = URL_SAFE_NO_PAD.decode(sig).unwrap();
        assert!(key.verify(body.as_bytes(), &sig).is_ok());
        assert!(key.verify(b"other", &sig).is_err());
    }
}
