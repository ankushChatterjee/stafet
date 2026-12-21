use std::{fmt, str::FromStr};

use uuid::Uuid;

use crate::Invalid;

/// What an ID names. Its prefix is on the wire, so an ID of the wrong kind
/// is refused where it is parsed rather than found missing later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IdKind {
    /// A message. A task's ID is its root message's.
    Message,
    Event,
    File,
    ApiKey,
    Invite,
    Challenge,
    /// A runner's session.
    Session,
    /// A policy: one stable ID across its versions.
    Policy,
}

impl IdKind {
    pub const ALL: [IdKind; 8] = [
        Self::Message,
        Self::Event,
        Self::File,
        Self::ApiKey,
        Self::Invite,
        Self::Challenge,
        Self::Session,
        Self::Policy,
    ];

    pub fn prefix(self) -> &'static str {
        match self {
            Self::Message => "msg",
            Self::Event => "evt",
            Self::File => "file",
            Self::ApiKey => "key",
            Self::Invite => "inv",
            Self::Challenge => "chl",
            Self::Session => "ses",
            Self::Policy => "pol",
        }
    }
}

/// An opaque ID: a kind's prefix, `_`, and a UUIDv7 as 32 lowercase hex
/// digits. Version 7 sorts by creation time, so IDs need no coordination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id {
    kind: IdKind,
    uuid: Uuid,
}

impl Id {
    /// A new ID, from the process's clock and randomness. The time only
    /// orders IDs; nothing compares it with a lease.
    pub fn new(kind: IdKind) -> Self {
        Self {
            kind,
            uuid: Uuid::now_v7(),
        }
    }

    /// An ID from a stored UUID, which must be version 7.
    pub fn from_uuid(kind: IdKind, uuid: Uuid) -> Result<Self, Invalid> {
        if uuid.get_version_num() != 7 {
            return Err(Invalid::new(format!(
                "{uuid} is a version {} UUID; IDs are version 7",
                uuid.get_version_num()
            )));
        }
        Ok(Self { kind, uuid })
    }

    /// Parses `s` and checks it is of `kind`.
    pub fn parse_as(kind: IdKind, s: &str) -> Result<Self, Invalid> {
        let id: Id = s.parse()?;
        if id.kind != kind {
            return Err(Invalid::new(format!(
                "{s:?} is not a {} ID; it should start with {}_",
                kind.prefix(),
                kind.prefix()
            )));
        }
        Ok(id)
    }

    pub fn kind(&self) -> IdKind {
        self.kind
    }

    pub fn uuid(&self) -> Uuid {
        self.uuid
    }
}

/// A `via` read leniently: a session's ID, or `None` for anything else, so
/// a row written before sessions (`runner:mbp`) still reads.
pub fn lenient_session<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Id>, D::Error> {
    let s: Option<String> = serde::Deserialize::deserialize(d)?;
    Ok(s.and_then(|s| Id::parse_as(IdKind::Session, &s).ok()))
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}_{}", self.kind.prefix(), self.uuid.simple())
    }
}

impl FromStr for Id {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        let Some((prefix, rest)) = s.split_once('_') else {
            return Err(Invalid::new(format!(
                "{s:?} is not an ID: expected a prefix such as msg_"
            )));
        };
        let kind = IdKind::ALL
            .into_iter()
            .find(|k| k.prefix() == prefix)
            .ok_or_else(|| Invalid::new(format!("{s:?} has an unknown ID prefix {prefix:?}")))?;
        if rest.len() != 32 || !rest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(Invalid::new(format!(
                "{s:?} is not an ID: after {prefix}_ come 32 lowercase hex digits"
            )));
        }
        let uuid = Uuid::parse_str(rest).map_err(|e| Invalid::new(format!("{s:?}: {e}")))?;
        Self::from_uuid(kind, uuid)
    }
}

crate::string_serde!(Id, "an ID such as msg_0193…");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_checks_kind() {
        let id = Id::new(IdKind::Message);
        let s = id.to_string();
        assert!(s.starts_with("msg_") && s.len() == 36);
        assert_eq!(s.parse::<Id>().unwrap(), id);
        assert!(Id::parse_as(IdKind::Event, &s).is_err());
        assert_eq!(Id::parse_as(IdKind::Message, &s).unwrap(), id);
    }

    #[test]
    fn refuses_bad_input() {
        for bad in [
            "",
            "msg",
            "msg_",
            "xyz_0193b2c0f0a07000800000000000000a",
            "msg_0193B2C0F0A07000800000000000000A",
            "msg_0193b2c0-f0a0-7000-8000-00000000000a",
            // version 4
            "msg_0193b2c0f0a04000800000000000000a",
        ] {
            let e = bad.parse::<Id>().unwrap_err();
            assert!(!e.0.is_empty(), "{bad}");
        }
    }

    #[test]
    fn sorts_by_creation() {
        let a = Id::new(IdKind::Event);
        let b = Id::new(IdKind::Event);
        assert!(a.to_string() <= b.to_string());
    }
}
