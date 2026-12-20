use std::{fmt, str::FromStr};

use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::Invalid;

/// A point in time, from the database's clock. RFC 3339 in UTC on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(OffsetDateTime);

impl Timestamp {
    pub const UNIX_EPOCH: Self = Self(OffsetDateTime::UNIX_EPOCH);

    /// Any offset is taken; it is stored and shown as UTC.
    pub fn new(t: OffsetDateTime) -> Self {
        Self(t.to_offset(UtcOffset::UTC))
    }

    pub fn from_unix_seconds(secs: i64) -> Result<Self, Invalid> {
        OffsetDateTime::from_unix_timestamp(secs)
            .map(Self)
            .map_err(|e| Invalid::new(format!("time out of range: {e}")))
    }

    pub fn unix_seconds(self) -> i64 {
        self.0.unix_timestamp()
    }

    pub fn get(self) -> OffsetDateTime {
        self.0
    }

    /// This time plus `secs` seconds, saturating rather than overflowing.
    pub fn plus_secs(self, secs: u64) -> Self {
        let secs = i64::try_from(secs).unwrap_or(i64::MAX);
        Self(
            self.0
                .checked_add(time::Duration::seconds(secs))
                .unwrap_or(self.0),
        )
    }
}

impl From<OffsetDateTime> for Timestamp {
    fn from(t: OffsetDateTime) -> Self {
        Self::new(t)
    }
}

impl From<Timestamp> for OffsetDateTime {
    fn from(t: Timestamp) -> Self {
        t.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0.format(&Rfc3339) {
            Ok(s) => f.write_str(&s),
            Err(_) => Err(fmt::Error),
        }
    }
}

impl FromStr for Timestamp {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        OffsetDateTime::parse(s, &Rfc3339)
            .map(Self::new)
            .map_err(|e| Invalid::new(format!("{s:?} is not an RFC 3339 time: {e}")))
    }
}

crate::string_serde!(Timestamp, "an RFC 3339 time");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_as_utc() {
        let t: Timestamp = "2026-12-17T10:00:00+02:00".parse().unwrap();
        assert_eq!(t.to_string(), "2026-12-17T08:00:00Z");
        assert!("yesterday".parse::<Timestamp>().is_err());
    }
}
