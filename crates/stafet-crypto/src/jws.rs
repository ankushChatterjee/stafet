//! Checking the signature of a JWS in compact form, as identity providers
//! and workload platforms sign their tokens. Verification only: Stafet's
//! own tokens are random strings, never JWTs.
//!
//! The algorithm is chosen from an allow-list and must match the key's
//! family, so `none`, HMAC with a public key as the secret, and a key of
//! one kind used as another are all refused before any arithmetic.

use std::str::FromStr;

use aws_lc_rs::signature::{self, RsaParameters, RsaPublicKeyComponents, UnparsedPublicKey};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

use crate::Error;

/// The algorithms accepted. Anything else, `none` and `HS*` included, is
/// refused when the header is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Alg {
    Rs256,
    Rs384,
    Rs512,
    Ps256,
    Ps384,
    Ps512,
    Es256,
    Es384,
    EdDsa,
}

impl FromStr for Alg {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        Ok(match s {
            "RS256" => Self::Rs256,
            "RS384" => Self::Rs384,
            "RS512" => Self::Rs512,
            "PS256" => Self::Ps256,
            "PS384" => Self::Ps384,
            "PS512" => Self::Ps512,
            "ES256" => Self::Es256,
            "ES384" => Self::Es384,
            "EdDSA" => Self::EdDsa,
            _ => return Err(Error::invalid("the token's algorithm is not accepted")),
        })
    }
}

impl Alg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rs256 => "RS256",
            Self::Rs384 => "RS384",
            Self::Rs512 => "RS512",
            Self::Ps256 => "PS256",
            Self::Ps384 => "PS384",
            Self::Ps512 => "PS512",
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::EdDsa => "EdDSA",
        }
    }

    fn rsa(self) -> Option<&'static RsaParameters> {
        Some(match self {
            Self::Rs256 => &signature::RSA_PKCS1_2048_8192_SHA256,
            Self::Rs384 => &signature::RSA_PKCS1_2048_8192_SHA384,
            Self::Rs512 => &signature::RSA_PKCS1_2048_8192_SHA512,
            Self::Ps256 => &signature::RSA_PSS_2048_8192_SHA256,
            Self::Ps384 => &signature::RSA_PSS_2048_8192_SHA384,
            Self::Ps512 => &signature::RSA_PSS_2048_8192_SHA512,
            _ => return None,
        })
    }
}

/// A public key from a JWKS, already decoded from base64url.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    Rsa { n: Vec<u8>, e: Vec<u8> },
    P256 { x: Vec<u8>, y: Vec<u8> },
    P384 { x: Vec<u8>, y: Vec<u8> },
    Ed25519 { x: Vec<u8> },
}

impl Key {
    /// From a JWK's members: `kty`, then `n` and `e`, or `crv`, `x` and `y`.
    /// `get` answers a member's string value.
    pub fn from_jwk<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Result<Self, Error> {
        let b = |name: &str| -> Result<Vec<u8>, Error> {
            let v = get(name).ok_or_else(|| Error::invalid(format!("the key has no {name}")))?;
            URL_SAFE_NO_PAD
                .decode(v)
                .map_err(|_| Error::invalid(format!("the key's {name} is not base64url")))
        };
        match (get("kty"), get("crv")) {
            (Some("RSA"), _) => Ok(Self::Rsa {
                n: b("n")?,
                e: b("e")?,
            }),
            (Some("EC"), Some("P-256")) => Ok(Self::P256 {
                x: b("x")?,
                y: b("y")?,
            }),
            (Some("EC"), Some("P-384")) => Ok(Self::P384 {
                x: b("x")?,
                y: b("y")?,
            }),
            (Some("OKP"), Some("Ed25519")) => Ok(Self::Ed25519 { x: b("x")? }),
            _ => Err(Error::invalid("the key's type is not one we accept")),
        }
    }
}

/// A compact JWS split into its parts: the header and payload as raw JSON,
/// the bytes the signature covers, and the signature.
#[derive(Debug, Clone)]
pub struct Compact {
    pub header: Vec<u8>,
    pub payload: Vec<u8>,
    pub signing_input: Vec<u8>,
    pub signature: Vec<u8>,
}

impl Compact {
    pub fn parse(token: &str) -> Result<Self, Error> {
        let bad = || Error::invalid("not a compact JWS");
        let mut parts = token.split('.');
        let (Some(h), Some(p), Some(s), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(bad());
        };
        let d = |x: &str| URL_SAFE_NO_PAD.decode(x).map_err(|_| bad());
        Ok(Self {
            header: d(h)?,
            payload: d(p)?,
            signing_input: token.as_bytes()[..h.len() + 1 + p.len()].to_vec(),
            signature: d(s)?,
        })
    }
}

/// Checks `signature` over `signing_input` with `key` under `alg`. A key
/// of another family than the algorithm's is refused.
pub fn verify(alg: Alg, key: &Key, signing_input: &[u8], signature: &[u8]) -> Result<(), Error> {
    let ok = match (alg, key) {
        (_, Key::Rsa { n, e }) => {
            let params = alg.rsa().ok_or(Error::Verify)?;
            RsaPublicKeyComponents { n, e }
                .verify(params, signing_input, signature)
                .is_ok()
        }
        (Alg::Es256, Key::P256 { x, y }) => ec(&signature::ECDSA_P256_SHA256_FIXED, 32, x, y)?
            .verify(signing_input, signature)
            .is_ok(),
        (Alg::Es384, Key::P384 { x, y }) => ec(&signature::ECDSA_P384_SHA384_FIXED, 48, x, y)?
            .verify(signing_input, signature)
            .is_ok(),
        (Alg::EdDsa, Key::Ed25519 { x }) => UnparsedPublicKey::new(&signature::ED25519, x)
            .verify(signing_input, signature)
            .is_ok(),
        _ => false,
    };
    if ok { Ok(()) } else { Err(Error::Verify) }
}

fn ec(
    alg: &'static signature::EcdsaVerificationAlgorithm,
    len: usize,
    x: &[u8],
    y: &[u8],
) -> Result<UnparsedPublicKey<Vec<u8>>, Error> {
    if x.len() != len || y.len() != len {
        return Err(Error::Verify);
    }
    let point = [&[4u8][..], x, y].concat();
    Ok(UnparsedPublicKey::new(alg, point))
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::{
        rand::SystemRandom,
        signature::{
            ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair, RsaKeyPair,
        },
    };

    use super::*;

    fn b64(b: &[u8]) -> String {
        URL_SAFE_NO_PAD.encode(b)
    }

    fn token(alg: &str, sign: impl Fn(&[u8]) -> Vec<u8>) -> String {
        let input = format!(
            "{}.{}",
            b64(format!(r#"{{"alg":"{alg}"}}"#).as_bytes()),
            b64(br#"{"sub":"x"}"#)
        );
        format!("{input}.{}", b64(&sign(input.as_bytes())))
    }

    fn check(t: &str, alg: Alg, key: &Key) -> Result<(), Error> {
        let c = Compact::parse(t)?;
        verify(alg, key, &c.signing_input, &c.signature)
    }

    #[test]
    fn each_family_verifies_and_refuses_tampering() {
        let rng = SystemRandom::new();
        let rsa = RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
        let comps = RsaPublicKeyComponents::<Vec<u8>>::from(rsa.public_key());
        let rsa_key = Key::Rsa {
            n: comps.n,
            e: comps.e,
        };
        let t = token("RS256", |m| {
            let mut s = vec![0; rsa.public_modulus_len()];
            rsa.sign(&signature::RSA_PKCS1_SHA256, &rng, m, &mut s)
                .unwrap();
            s
        });
        assert!(check(&t, Alg::Rs256, &rsa_key).is_ok());
        assert!(check(&t, Alg::Ps256, &rsa_key).is_err());

        let ec = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let p = ec.public_key().as_ref();
        let ec_key = Key::P256 {
            x: p[1..33].to_vec(),
            y: p[33..].to_vec(),
        };
        let t = token("ES256", |m| ec.sign(&rng, m).unwrap().as_ref().to_vec());
        assert!(check(&t, Alg::Es256, &ec_key).is_ok());
        assert!(check(&t, Alg::Es384, &ec_key).is_err());
        assert!(check(&t, Alg::Rs256, &ec_key).is_err());

        let ed = Ed25519KeyPair::generate().unwrap();
        let ed_key = Key::Ed25519 {
            x: ed.public_key().as_ref().to_vec(),
        };
        let t = token("EdDSA", |m| ed.sign(m).as_ref().to_vec());
        assert!(check(&t, Alg::EdDsa, &ed_key).is_ok());
        let mut parts: Vec<&str> = t.split('.').collect();
        let other = b64(br#"{"sub":"y"}"#);
        parts[1] = &other;
        assert!(check(&parts.join("."), Alg::EdDsa, &ed_key).is_err());
    }

    #[test]
    fn refuses_none_and_hmac() {
        for a in ["none", "HS256", "HS512", "", "rs256", "ES512"] {
            assert!(a.parse::<Alg>().is_err(), "{a}");
        }
        assert!(Compact::parse("a.b").is_err());
        assert!(Compact::parse("a.b.c.d").is_err());
    }
}
