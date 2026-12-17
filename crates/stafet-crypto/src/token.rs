//! The board's own bearer tokens: 256 random bits, shown once, stored only
//! as a SHA-256 hash. Only the board checks them, so a signature would
//! prove nothing; deleting the row revokes one.

use std::fmt;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use zeroize::Zeroizing;

use crate::{Error, hex, random, sha256};

/// What a token is for. The letter after `stf_` says, so a token pasted in
/// the wrong place is refused before a lookup, and a leaked one in a log is
/// recognisable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    Access,
    Refresh,
    /// For one claim; see `docs/04_tasks.md`.
    Attempt,
    ApiKey,
    Invite,
    /// The key in an inbound hook's URL.
    Hook,
    /// A challenge nonce.
    Nonce,
}

impl TokenKind {
    pub const ALL: [TokenKind; 7] = [
        Self::Access,
        Self::Refresh,
        Self::Attempt,
        Self::ApiKey,
        Self::Invite,
        Self::Hook,
        Self::Nonce,
    ];

    pub fn letter(self) -> char {
        match self {
            Self::Access => 'a',
            Self::Refresh => 'r',
            Self::Attempt => 't',
            Self::ApiKey => 'k',
            Self::Invite => 'i',
            Self::Hook => 'h',
            Self::Nonce => 'n',
        }
    }
}

const PREFIX: &str = "stf_";
/// 32 bytes in unpadded base64url.
const BODY_LEN: usize = 43;
const LEN: usize = PREFIX.len() + 1 + BODY_LEN;

/// A token's text. Zeroized on drop; `Debug` shows only its kind.
#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    kind: TokenKind,
    text: Zeroizing<String>,
}

impl Token {
    pub fn generate(kind: TokenKind) -> Result<Self, Error> {
        let bytes = Zeroizing::new(random::<32>()?);
        let mut text = Zeroizing::new(String::with_capacity(LEN));
        text.push_str(PREFIX);
        text.push(kind.letter());
        URL_SAFE_NO_PAD.encode_string(bytes.as_slice(), &mut text);
        Ok(Self { kind, text })
    }

    /// Checks the shape only; whether it is a real token is the store's to say.
    pub fn parse(s: &str) -> Result<Self, Error> {
        let bad = || Error::invalid("not a Stafet token");
        let rest = s.strip_prefix(PREFIX).ok_or_else(bad)?;
        let mut chars = rest.chars();
        let letter = chars.next().ok_or_else(bad)?;
        let kind = TokenKind::ALL
            .into_iter()
            .find(|k| k.letter() == letter)
            .ok_or_else(bad)?;
        let body = chars.as_str();
        let ok = body.len() == BODY_LEN
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && URL_SAFE_NO_PAD.decode(body).is_ok_and(|d| d.len() == 32);
        if !ok {
            return Err(bad());
        }
        Ok(Self {
            kind,
            text: Zeroizing::new(s.to_owned()),
        })
    }

    pub fn kind(&self) -> TokenKind {
        self.kind
    }

    /// The text, to hand to its holder once.
    pub fn expose(&self) -> &str {
        &self.text
    }

    /// What the store keeps and looks up by.
    pub fn hash(&self) -> TokenHash {
        TokenHash(sha256(self.text.as_bytes()))
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token({:?}, ..)", self.kind)
    }
}

/// SHA-256 of a token's text. A plain hash is enough: the input has 256
/// bits of entropy, so there is nothing to guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TokenHash(pub [u8; 32]);

impl TokenHash {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for TokenHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex(&self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_kind_and_hash() {
        let t = Token::generate(TokenKind::Attempt).unwrap();
        assert_eq!(t.expose().len(), 48);
        assert!(t.expose().starts_with("stf_t"));
        let back = Token::parse(t.expose()).unwrap();
        assert_eq!(back.kind(), TokenKind::Attempt);
        assert_eq!(back.hash(), t.hash());
        assert_eq!(t.hash().0, sha256(t.expose().as_bytes()));
        assert_ne!(
            Token::generate(TokenKind::Attempt).unwrap().hash(),
            t.hash()
        );
    }

    #[test]
    fn debug_hides_the_text() {
        let t = Token::generate(TokenKind::Access).unwrap();
        let body = &t.expose()[5..];
        assert!(!format!("{t:?}").contains(body));
    }

    #[test]
    fn refuses_other_shapes() {
        let good = Token::generate(TokenKind::Access).unwrap();
        let s = good.expose();
        let swapped_kind = format!("stf_z{}", &s[5..]);
        let short = &s[..s.len() - 1];
        let long = format!("{s}A");
        let bad_char = format!("{}+", &s[..s.len() - 1]);
        for bad in [
            "",
            "stf_",
            "Bearer x",
            short,
            &long,
            &swapped_kind,
            &bad_char,
        ] {
            assert!(Token::parse(bad).is_err(), "{bad}");
        }
    }
}
