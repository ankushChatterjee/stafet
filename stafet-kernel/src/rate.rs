//! How many requests one ID may send: a token bucket for each principal,
//! in this copy's memory, so counting costs the database nothing. With
//! several copies an ID gets up to the rate from each.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
    time::Instant,
};

use axum::http::{Method, request::Parts};
use stafet_proto::Principal;

use crate::{Config, Error, Result};

/// Entries kept before the ones that no longer matter are dropped.
const KEEP: usize = 10_000;

pub(crate) struct Limiter {
    rate: f64,
    burst: f64,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    buckets: HashMap<String, Bucket>,
    /// The hashes of tokens refused, and whose they are: while that ID is
    /// over its rate they are refused before the database is asked.
    refused: HashMap<[u8; 32], String>,
}

struct Bucket {
    left: f64,
    at: Instant,
}

impl Limiter {
    pub fn new(c: &Config) -> Self {
        Self {
            rate: f64::from(c.rate),
            burst: f64::from(c.rate_burst.max(1)),
            state: Mutex::default(),
        }
    }

    fn off(&self) -> bool {
        self.rate == 0.0
    }

    fn now(&self, b: &Bucket, now: Instant) -> f64 {
        let since = now.saturating_duration_since(b.at).as_secs_f64();
        (b.left + since * self.rate).min(self.burst)
    }

    fn over(&self, who: &str, left: f64) -> Error {
        let wait = ((1.0 - left) / self.rate).ceil().clamp(1.0, 60.0);
        Error::busy(
            format!("{who} sends more than {} requests a second", self.rate),
            wait as u32,
        )
    }

    /// Refuses a token whose ID is known to be over its rate.
    pub fn known(&self, token: &[u8; 32], now: Instant) -> Result<()> {
        if self.off() {
            return Ok(());
        }
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(who) = s.refused.get(token).cloned() else {
            return Ok(());
        };
        let left = s.buckets.get(&who).map_or(self.burst, |b| self.now(b, now));
        if left < 1.0 {
            return Err(self.over(&who, left));
        }
        s.refused.remove(token);
        Ok(())
    }

    /// Counts one request, or refuses it.
    pub fn take(&self, who: &Principal, token: &[u8; 32], now: Instant) -> Result<()> {
        if self.off() {
            return Ok(());
        }
        let who = who.to_string();
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if s.buckets.len() >= KEEP {
            s.buckets.retain(|_, b| self.now(b, now) < self.burst);
        }
        let b = s.buckets.entry(who.clone()).or_insert(Bucket {
            left: self.burst,
            at: now,
        });
        b.left = self.now(b, now);
        b.at = now;
        if b.left >= 1.0 {
            b.left -= 1.0;
            return Ok(());
        }
        let left = b.left;
        if s.refused.len() >= KEEP {
            s.refused.clear();
        }
        s.refused.insert(*token, who.clone());
        Err(self.over(&who, left))
    }

    /// Counts `more` for a request that does the work of several. The ID
    /// goes into debt rather than have work it began refused.
    pub fn charge(&self, who: &Principal, more: usize) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(b) = s.buckets.get_mut(&who.to_string()) {
            b.left -= more as f64;
        }
    }
}

/// Renewals are not counted: there is one per claim every third of a lease,
/// and an ID over its rate must not lose the work it holds.
pub(crate) fn counted(parts: &Parts) -> bool {
    !(parts.method == Method::POST && parts.uri.path().ends_with("/renew"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn an_id_gets_its_burst_then_its_rate_and_no_other_id_pays() {
        let mut c = Config::new("");
        (c.rate, c.rate_burst) = (10, 5);
        let l = Limiter::new(&c);
        let (a, b): (Principal, Principal) = ("svc:a".parse().unwrap(), "svc:b".parse().unwrap());
        let (ta, tb) = ([1; 32], [2; 32]);
        let t0 = Instant::now();
        for _ in 0..5 {
            l.take(&a, &ta, t0).unwrap();
        }
        l.known(&ta, t0).unwrap();
        assert!(matches!(l.take(&a, &ta, t0), Err(Error::Busy { .. })));
        assert!(l.known(&ta, t0).is_err(), "refused before the database");
        l.take(&b, &tb, t0).unwrap();
        l.known(&tb, t0).unwrap();

        let later = t0 + Duration::from_millis(250);
        l.known(&ta, later).unwrap();
        assert_eq!((0..5).filter(|_| l.take(&a, &ta, later).is_ok()).count(), 2);

        // A batch of 20 is paid off before the next request.
        l.charge(&b, 20);
        assert!(l.take(&b, &tb, t0 + Duration::from_secs(1)).is_err());
        l.take(&b, &tb, t0 + Duration::from_secs(2)).unwrap();
    }
}
