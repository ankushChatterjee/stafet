use std::{fmt, str::FromStr};

use crate::Invalid;

/// A place in the log. On the wire an opaque string; inside, the event's
/// transaction ID and its global ID, the order readers see events in
/// (`docs/01_architecture.md`, "The log cursor never skips"). `0` is the
/// beginning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Cursor {
    pub xid: u64,
    pub gid: i64,
}

impl Cursor {
    pub const START: Cursor = Cursor { xid: 0, gid: 0 };

    pub fn new(xid: u64, gid: i64) -> Self {
        Self { xid, gid }
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::START {
            f.write_str("0")
        } else {
            write!(f, "{:x}-{:x}", self.xid, self.gid as u64)
        }
    }
}

impl FromStr for Cursor {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        if s == "0" {
            return Ok(Self::START);
        }
        let bad = || {
            Invalid::new(format!(
                "{s:?} is not a cursor; use one the server gave, or 0 for the beginning"
            ))
        };
        let (x, g) = s.split_once('-').ok_or_else(bad)?;
        let hex =
            |p: &str| !p.is_empty() && p.len() <= 16 && p.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex(x) || !hex(g) {
            return Err(bad());
        }
        let xid = u64::from_str_radix(x, 16).map_err(|_| bad())?;
        // The bits of the i64, so every gid round-trips.
        let gid = u64::from_str_radix(g, 16).map_err(|_| bad())? as i64;
        Ok(Self { xid, gid })
    }
}

crate::string_serde!(Cursor, "a cursor the server gave, or 0");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for c in [
            Cursor::START,
            Cursor::new(1, 1),
            Cursor::new(u64::MAX, i64::MAX),
            Cursor::new(7, -1),
        ] {
            assert_eq!(c.to_string().parse::<Cursor>().unwrap(), c);
        }
        assert_eq!(Cursor::START.to_string(), "0");
        for bad in ["", "-", "1-", "x-1", "1-1ffffffffffffffff", "1-2-3"] {
            assert!(bad.parse::<Cursor>().is_err(), "{bad}");
        }
    }

    #[test]
    fn orders_by_xid_then_gid() {
        assert!(Cursor::new(1, 9) < Cursor::new(2, 1));
        assert!(Cursor::new(2, 1) < Cursor::new(2, 2));
    }
}
