//! When to try a request again, and how long to wait first.

use std::time::Duration;

/// Exponential backoff with full jitter, so many clients that failed
/// together do not come back together.
#[derive(Debug, Clone)]
pub struct Retry {
    /// Tries in all, the first included. 1 turns retries off.
    pub attempts: u32,
    pub base: Duration,
    pub max_delay: Duration,
    /// The longest `Retry-After` honoured; a longer one ends the retries.
    pub max_retry_after: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Self {
            attempts: 5,
            base: Duration::from_millis(200),
            max_delay: Duration::from_secs(10),
            max_retry_after: Duration::from_secs(60),
        }
    }
}

impl Retry {
    pub fn none() -> Self {
        Self {
            attempts: 1,
            ..Self::default()
        }
    }

    /// The wait before try `n` (1 for the first retry).
    pub fn delay(&self, n: u32) -> Duration {
        let cap = self
            .base
            .saturating_mul(1u32 << n.saturating_sub(1).min(16))
            .min(self.max_delay);
        let ms = u64::try_from(cap.as_millis()).unwrap_or(u64::MAX);
        Duration::from_millis(fastrand::u64(ms / 2..=ms.max(1)))
    }
}

/// `Retry-After` in seconds. The HTTP-date form is not used by Stafet.
pub(crate) fn retry_after(h: &reqwest::header::HeaderMap) -> Option<Duration> {
    h.get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_grows_and_is_capped() {
        let r = Retry::default();
        for n in 1..40 {
            let d = r.delay(n);
            assert!(d <= r.max_delay, "{n}: {d:?}");
        }
        assert!(r.delay(1) <= Duration::from_millis(200));
        assert!(r.delay(6) >= Duration::from_secs(3));
    }
}
