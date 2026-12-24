//! Stafet's wire types. The meaning of each is in `docs/02_protocol.md`.
//!
//! Requests refuse unknown fields, so a typo is an error rather than a
//! silently ignored option. Responses ignore unknown fields, so a newer
//! server can add one without breaking an older client.

mod channel;
pub mod credentials;
mod cursor;
mod error;
mod event;
mod id;
mod invalid;
mod objects;
mod pattern;
mod principal;
pub mod resources;
mod timestamp;

pub mod api;

/// Re-exported so a crate that only depends on this one can name `Value`.
pub use serde_json;

pub use channel::ChannelPath;
pub use cursor::Cursor;
pub use error::{ApiError, ErrorBody, ErrorCode};
pub use event::{ClaimEnd, Event, EventKind, TaskEventData};
pub use id::{Id, IdKind};
pub use invalid::Invalid;
pub use objects::{
    Agent, AgentCard, AgentRun, AgentSource, Approval, ApprovalRequest, AttemptRef, Check, Due,
    DueKind, Hold, HoldKind, Holder, Labels, Limits, Message, Outcome, PERMISSION_KINDS,
    Permission, Ran, RunsOn, Skill, Task, TaskState, Want,
};
pub use pattern::AgentPattern;
pub use principal::{Principal, PrincipalKind, Resource, Verb};
pub use timestamp::Timestamp;

/// The protocol version this crate describes, as served at `/.well-known/stafet`.
pub const PROTOCOL_VERSION: &str = "1";

/// Most bytes an `Idempotency-Key` may have.
pub const MAX_IDEMPOTENCY_KEY: usize = 200;

/// Longest a request may wait for an answer, in seconds.
pub const MAX_WAIT_SECS: u64 = 60;

/// Implements `Serialize` and `Deserialize` through `Display` and `FromStr`,
/// for types that are strings on the wire.
macro_rules! string_serde {
    ($ty:ty, $what:literal) => {
        impl serde::Serialize for $ty {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }
        impl<'de> serde::Deserialize<'de> for $ty {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                struct V;
                impl serde::de::Visitor<'_> for V {
                    type Value = $ty;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str($what)
                    }
                    fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<$ty, E> {
                        v.parse().map_err(E::custom)
                    }
                }
                d.deserialize_str(V)
            }
        }
    };
}
pub(crate) use string_serde;
