//! Channels, messages, labels and events.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ChannelPath, Cursor, Event, EventKind, Id, Invalid, Labels, Message, Principal, Timestamp,
};

/// `POST /channels/{path}/messages`. With `thread`, a reply.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostMessage {
    pub text: String,
    #[serde(default)]
    pub data: Option<Value>,
    #[serde(default)]
    pub files: Vec<Id>,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub thread: Option<Id>,
}

/// `GET /channels?under=`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelsQuery {
    #[serde(default)]
    pub under: Option<ChannelPath>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub channel: ChannelPath,
    pub last_seq: u64,
    pub last_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Channels {
    pub channels: Vec<ChannelSummary>,
}

/// `GET /channels/{path}/messages?before=&limit=`. `before` is a `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesQuery {
    #[serde(default)]
    pub before: Option<u64>,
    #[serde(default)]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Messages {
    pub messages: Vec<Message>,
}

/// `GET /threads/{id}?after_seq=&limit=`: a page of a thread, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_seq: Option<u64>,
    /// At most [`MAX_THREAD_PAGE`], the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// The most messages in one page of a thread, and the default.
pub const MAX_THREAD_PAGE: u32 = 200;
/// A page of a thread stops early once its messages' text and data pass
/// this many bytes; it always holds at least one message.
pub const MAX_THREAD_PAGE_BYTES: usize = 1 << 20;

/// A page of a thread, root first. `next` is the `after_seq` of the next
/// page, or null at the end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub messages: Vec<Message>,
    #[serde(default)]
    pub next: Option<u64>,
}

/// A channel's settings as they apply to it, inherited down the tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSettings {
    /// Who gets a task nobody else would take.
    pub person: Option<Principal>,
    /// Seconds an agent has to start a ready task.
    pub start_deadline: u64,
}

impl ChannelSettings {
    pub const DEFAULT_START_DEADLINE: u64 = 120;
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            person: None,
            start_deadline: Self::DEFAULT_START_DEADLINE,
        }
    }
}

/// `PUT /channels/{path}/settings`. A field left out is inherited.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutChannelSettings {
    #[serde(default)]
    pub person: Option<Principal>,
    #[serde(default)]
    pub start_deadline: Option<u64>,
}

/// `POST /messages/{id}/labels`. With `if_absent`, refused with 409 if any
/// key in `set` is already there. All or nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LabelRequest {
    #[serde(default)]
    pub set: Labels,
    #[serde(default)]
    pub remove: Vec<String>,
    #[serde(default)]
    pub if_absent: bool,
}

/// `GET /events` and `GET /events/stream`. No cursor starts at the end.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsQuery {
    #[serde(default)]
    pub cursor: Option<Cursor>,
    #[serde(default)]
    pub under: Option<ChannelPath>,
    /// Comma-separated kinds; see [`EventsQuery::kinds`].
    #[serde(default)]
    pub kinds: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub wait: Option<u64>,
}

impl EventsQuery {
    /// The kinds asked for; empty for all.
    pub fn kinds(&self) -> Result<Vec<EventKind>, Invalid> {
        match &self.kinds {
            None => Ok(vec![]),
            Some(s) => s
                .split(',')
                .filter(|k| !k.is_empty())
                .map(str::parse)
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Events {
    pub events: Vec<Event>,
    /// Where to read from next.
    pub cursor: Cursor,
}
