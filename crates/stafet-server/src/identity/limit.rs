//! Failures counted per client address, in memory, so guessing at tokens
//! or signatures gets slow. Each copy counts its own; that is enough to
//! make guessing pointless, and costs no database write.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, FromRequestParts},
    http::request::Parts,
};
use stafet_kernel::{Ctx, Error, Result};

/// The peer's address, when the server was started with it (`App::serve`).
#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub Option<IpAddr>);

impl FromRequestParts<Ctx> for ClientIp {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _: &Ctx) -> Result<Self> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0.ip()),
        ))
    }
}

/// At most `max` failures per address in a `window`.
pub struct Limiter {
    max: u32,
    window: Duration,
    seen: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

/// Addresses remembered at once. Past this the oldest windows are dropped.
const MAX_ADDRESSES: usize = 10_000;

impl Limiter {
    pub fn new(max: u32, window: Duration) -> Self {
        Self {
            max,
            window,
            seen: Mutex::new(HashMap::new()),
        }
    }

    /// 429 if this address has failed too often lately.
    pub fn check(&self, ip: ClientIp) -> Result<()> {
        let Some(key) = ip.0.map(group) else {
            return Ok(());
        };
        let seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        match seen.get(&key) {
            Some((start, n)) if *n >= self.max && start.elapsed() < self.window => {
                let left = self.window.saturating_sub(start.elapsed()).as_secs();
                Err(Error::busy(
                    "too many failed attempts from this address",
                    u32::try_from(left.max(1)).unwrap_or(u32::MAX),
                ))
            }
            _ => Ok(()),
        }
    }

    pub fn fail(&self, ip: ClientIp) {
        let Some(key) = ip.0.map(group) else { return };
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() >= MAX_ADDRESSES {
            let window = self.window;
            seen.retain(|_, (start, _)| start.elapsed() < window);
            if seen.len() >= MAX_ADDRESSES {
                seen.clear();
            }
        }
        let entry = seen.entry(key).or_insert((Instant::now(), 0));
        if entry.0.elapsed() >= self.window {
            *entry = (Instant::now(), 0);
        }
        entry.1 = entry.1.saturating_add(1);
    }
}

/// An IPv6 client usually holds a whole /64, so that is what is counted.
fn group(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => {
            let mut s = v6.segments();
            s[4..].fill(0);
            IpAddr::from(s)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_failures_per_address() {
        let l = Limiter::new(2, Duration::from_secs(60));
        let a = ClientIp(Some("10.0.0.1".parse().unwrap()));
        let b = ClientIp(Some("10.0.0.2".parse().unwrap()));
        l.fail(a);
        assert!(l.check(a).is_ok());
        l.fail(a);
        assert!(l.check(a).is_err());
        assert!(l.check(b).is_ok());
        let v6 = |s: &str| ClientIp(Some(s.parse().unwrap()));
        l.fail(v6("2001:db8::1"));
        l.fail(v6("2001:db8::2"));
        assert!(l.check(v6("2001:db8::ffff")).is_err(), "one /64");
    }
}
