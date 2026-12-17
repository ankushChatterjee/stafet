//! Webhook signatures: Standard Webhooks for what Stafet sends and for
//! senders that use it, and GitHub's and PagerDuty's schemes for theirs.
//! All are HMAC-SHA-256; every comparison is constant time.

use std::fmt;

use aws_lc_rs::hmac;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use zeroize::Zeroizing;

use crate::{Error, from_hex, hex, random};

/// How far a Standard Webhooks timestamp may be from now, in seconds.
pub const DEFAULT_TOLERANCE_SECS: u64 = 300;

/// A signing secret. Zeroized on drop; `Debug` shows nothing of it.
#[derive(Clone, PartialEq, Eq)]
pub struct WebhookSecret(Zeroizing<Vec<u8>>);

impl WebhookSecret {
    /// 256 random bits.
    pub fn generate() -> Result<Self, Error> {
        Ok(Self(Zeroizing::new(random::<32>()?.to_vec())))
    }

    pub fn from_bytes(b: &[u8]) -> Self {
        Self(Zeroizing::new(b.to_vec()))
    }

    /// Standard Webhooks' text form: `whsec_` and base64.
    pub fn to_whsec(&self) -> Zeroizing<String> {
        let mut s = Zeroizing::new(String::from("whsec_"));
        STANDARD.encode_string(&self.0[..], &mut s);
        s
    }

    pub fn from_whsec(s: &str) -> Result<Self, Error> {
        let b64 = s.strip_prefix("whsec_").unwrap_or(s);
        STANDARD
            .decode(b64)
            .map(|b| Self(Zeroizing::new(b)))
            .map_err(|_| Error::invalid("a whsec_ secret is base64"))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn key(&self) -> hmac::Key {
        hmac::Key::new(hmac::HMAC_SHA256, &self.0)
    }
}

impl fmt::Debug for WebhookSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("WebhookSecret(..)")
    }
}

/// Why a delivery's signature was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebhookError {
    #[error("the signature header is missing or malformed")]
    Malformed,
    #[error("the timestamp is outside the tolerance")]
    Stale,
    #[error("no signature matches")]
    Mismatch,
}

fn standard_content(id: &str, timestamp: i64, body: &[u8]) -> Vec<u8> {
    let mut c = format!("{id}.{timestamp}.").into_bytes();
    c.extend_from_slice(body);
    c
}

/// The `webhook-signature` value for a delivery: `v1,` and base64.
pub fn sign_standard(secret: &WebhookSecret, id: &str, timestamp: i64, body: &[u8]) -> String {
    let tag = hmac::sign(&secret.key(), &standard_content(id, timestamp, body));
    format!("v1,{}", STANDARD.encode(tag.as_ref()))
}

/// Checks a Standard Webhooks delivery. `signatures` is the header's
/// value: space-separated `v1,<base64>` entries, any of which may match
/// (senders rotating a secret send two). Other versions are ignored.
pub fn verify_standard(
    secret: &WebhookSecret,
    id: &str,
    timestamp: &str,
    signatures: &str,
    body: &[u8],
    now: i64,
    tolerance_secs: u64,
) -> Result<(), WebhookError> {
    let ts: i64 = timestamp
        .trim()
        .parse()
        .map_err(|_| WebhookError::Malformed)?;
    if now.abs_diff(ts) > tolerance_secs {
        return Err(WebhookError::Stale);
    }
    let content = standard_content(id, ts, body);
    let tags = signatures
        .split_whitespace()
        .filter_map(|s| s.strip_prefix("v1,"))
        .filter_map(|b| STANDARD.decode(b).ok());
    any_matches(&secret.key(), &content, tags)
}

/// `X-Hub-Signature-256: sha256=<hex>`, as GitHub sends it.
pub fn sign_github(secret: &WebhookSecret, body: &[u8]) -> String {
    format!("sha256={}", hex(hmac::sign(&secret.key(), body).as_ref()))
}

pub fn verify_github(
    secret: &WebhookSecret,
    header: &str,
    body: &[u8],
) -> Result<(), WebhookError> {
    let tag = header
        .trim()
        .strip_prefix("sha256=")
        .and_then(|h| from_hex(h).ok())
        .ok_or(WebhookError::Malformed)?;
    any_matches(&secret.key(), body, [tag])
}

/// `X-PagerDuty-Signature: v1=<hex>`, comma-separated when PagerDuty is
/// rotating its secret.
pub fn sign_pagerduty(secret: &WebhookSecret, body: &[u8]) -> String {
    format!("v1={}", hex(hmac::sign(&secret.key(), body).as_ref()))
}

pub fn verify_pagerduty(
    secret: &WebhookSecret,
    header: &str,
    body: &[u8],
) -> Result<(), WebhookError> {
    let tags = header
        .split(',')
        .filter_map(|s| s.trim().strip_prefix("v1="))
        .filter_map(|h| from_hex(h).ok());
    any_matches(&secret.key(), body, tags)
}

/// For senders that cannot sign: the secret itself, sent in a header.
/// Compared in constant time.
pub fn verify_token(secret: &str, presented: &str) -> Result<(), WebhookError> {
    if presented.is_empty() {
        return Err(WebhookError::Malformed);
    }
    if crate::constant_time_eq(secret.as_bytes(), presented.trim().as_bytes()) {
        Ok(())
    } else {
        Err(WebhookError::Mismatch)
    }
}

/// Checks every candidate, so the time taken does not say which matched.
fn any_matches(
    key: &hmac::Key,
    data: &[u8],
    tags: impl IntoIterator<Item = Vec<u8>>,
) -> Result<(), WebhookError> {
    let mut seen = false;
    let mut ok = false;
    for t in tags {
        seen = true;
        ok |= hmac::verify(key, data, &t).is_ok();
    }
    match (seen, ok) {
        (false, _) => Err(WebhookError::Malformed),
        (true, false) => Err(WebhookError::Mismatch),
        (true, true) => Ok(()),
    }
}

/// A random ID for an outbound delivery, `msg_` and base64url.
pub fn delivery_id() -> Result<String, Error> {
    Ok(format!("msg_{}", URL_SAFE_NO_PAD.encode(random::<16>()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    // From the Standard Webhooks reference libraries' tests.
    const SW_SECRET: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";
    const SW_ID: &str = "msg_p5jXN8AQM9LWM0D4loKWxJek";
    const SW_TS: i64 = 1614265330;
    const SW_BODY: &[u8] = br#"{"test": 2432232314}"#;
    const SW_SIG: &str = "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=";

    fn sw() -> WebhookSecret {
        WebhookSecret::from_whsec(SW_SECRET).unwrap()
    }

    #[test]
    fn standard_matches_the_published_vector() {
        assert_eq!(sign_standard(&sw(), SW_ID, SW_TS, SW_BODY), SW_SIG);
        let ts = SW_TS.to_string();
        verify_standard(&sw(), SW_ID, &ts, SW_SIG, SW_BODY, SW_TS, 300).unwrap();
    }

    #[test]
    fn standard_refuses_tampering_and_stale_times() {
        let ts = SW_TS.to_string();
        let v = |id, ts: &str, sig, body, now| verify_standard(&sw(), id, ts, sig, body, now, 300);
        assert_eq!(
            v(SW_ID, &ts, SW_SIG, b"{}", SW_TS),
            Err(WebhookError::Mismatch)
        );
        assert_eq!(
            v("msg_other", &ts, SW_SIG, SW_BODY, SW_TS),
            Err(WebhookError::Mismatch)
        );
        let later = (SW_TS + 1).to_string();
        assert_eq!(
            v(SW_ID, &later, SW_SIG, SW_BODY, SW_TS),
            Err(WebhookError::Mismatch)
        );
        assert_eq!(
            v(SW_ID, &ts, SW_SIG, SW_BODY, SW_TS + 301),
            Err(WebhookError::Stale)
        );
        assert_eq!(
            v(SW_ID, &ts, SW_SIG, SW_BODY, SW_TS - 301),
            Err(WebhookError::Stale)
        );
        assert_eq!(
            v(SW_ID, "soon", SW_SIG, SW_BODY, SW_TS),
            Err(WebhookError::Malformed)
        );
        assert_eq!(
            v(SW_ID, &ts, "v2,abc", SW_BODY, SW_TS),
            Err(WebhookError::Malformed)
        );
        let other = WebhookSecret::generate().unwrap();
        let wrong = verify_standard(&other, SW_ID, &ts, SW_SIG, SW_BODY, SW_TS, 300);
        assert_eq!(wrong, Err(WebhookError::Mismatch));
    }

    #[test]
    fn standard_accepts_any_of_several_signatures() {
        let ts = SW_TS.to_string();
        let header = format!("v1,AAAA v1a,xyz {SW_SIG}");
        verify_standard(&sw(), SW_ID, &ts, &header, SW_BODY, SW_TS, 300).unwrap();
    }

    // From GitHub's documentation on validating webhook deliveries.
    #[test]
    fn github_matches_the_published_vector() {
        let s = WebhookSecret::from_bytes(b"It's a Secret to Everybody");
        let sig = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert_eq!(sign_github(&s, b"Hello, World!"), sig);
        verify_github(&s, sig, b"Hello, World!").unwrap();
        assert_eq!(
            verify_github(&s, sig, b"Hello, World?"),
            Err(WebhookError::Mismatch)
        );
        assert_eq!(
            verify_github(&s, "sha1=abc", b"x"),
            Err(WebhookError::Malformed)
        );
    }

    #[test]
    fn pagerduty_v1_with_rotation() {
        let old = WebhookSecret::generate().unwrap();
        let new = WebhookSecret::generate().unwrap();
        let body = br#"{"event":{"event_type":"incident.triggered"}}"#;
        let header = format!(
            "{},{}",
            sign_pagerduty(&old, body),
            sign_pagerduty(&new, body)
        );
        verify_pagerduty(&new, &header, body).unwrap();
        verify_pagerduty(&old, &header, body).unwrap();
        let stranger = WebhookSecret::generate().unwrap();
        assert_eq!(
            verify_pagerduty(&stranger, &header, body),
            Err(WebhookError::Mismatch)
        );
        assert_eq!(
            verify_pagerduty(&new, &header, b"{}"),
            Err(WebhookError::Mismatch)
        );
        assert_eq!(
            verify_pagerduty(&new, "v0=ab", body),
            Err(WebhookError::Malformed)
        );
    }

    #[test]
    fn secrets_round_trip_and_stay_hidden() {
        let s = WebhookSecret::generate().unwrap();
        assert_eq!(WebhookSecret::from_whsec(&s.to_whsec()).unwrap(), s);
        assert_eq!(format!("{s:?}"), "WebhookSecret(..)");
        assert!(delivery_id().unwrap().starts_with("msg_"));
    }
}
