//! Channels, messages, labels and events.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ChannelPath, Cursor, Event, EventKind, Id, Invalid, Labels, Message, Principal, Timestamp,
    credentials::Need,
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

/// `GET /channels?under=&closed=`. `closed` lists closed ones instead.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChannelsQuery {
    #[serde(default)]
    pub under: Option<ChannelPath>,
    #[serde(default)]
    pub closed: bool,
}

/// `POST /channels/{path}/close`. A channel with others under it needs
/// `under`, which closes them all.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseChannel {
    #[serde(default)]
    pub under: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub channel: ChannelPath,
    pub by: Principal,
    pub at: Timestamp,
    /// Open tasks there and below when it closed, canceled just after.
    pub canceling: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub channel: ChannelPath,
    pub last_seq: u64,
    pub last_at: Option<Timestamp>,
    /// The account that first wrote in this exact channel, set once by the
    /// board (`docs/03_log.md#who-opened-a-channel`). Absent for a channel
    /// older than the record, or one the board's own helpers opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<Principal>,
    /// When, by the database's clock; absent with `opener` for older ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_at: Option<Timestamp>,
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
    /// Who may start a thread or a task here. Empty: anyone who may post.
    /// Anyone else may only reply, where replying is allowed.
    #[serde(default)]
    pub posters: Vec<Principal>,
    /// What the channel is for, and what its members should know: shown
    /// to an agent with each task it claims here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Unused: an agent's owner says what it takes, with a policy. A value
    /// stored before is still shown, and decides nothing.
    #[serde(default)]
    pub join: JoinPolicy,
    /// The most agents the ranker offers a task to at first (wave 1).
    #[serde(default = "default_wave1_max")]
    pub wave1_max: u32,
    /// The credentials the channel's tasks need the runner to hold: each
    /// ancestor's list, then this channel's own, a name listed again
    /// replacing its description ([`crate::credentials::merge_needs`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Need>,
}

/// What a channel offers a task to at first when none sets it.
pub const DEFAULT_WAVE1_MAX: u32 = 5;
/// The most `wave1_max` accepts.
pub const MAX_WAVE1_MAX: u32 = 50;

fn default_wave1_max() -> u32 {
    DEFAULT_WAVE1_MAX
}

/// Who might join an agent to a channel, before policies. Unused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JoinPolicy {
    /// Only whoever manages the channel.
    #[default]
    Closed,
    /// Also an agent's owner.
    Open,
}

impl JoinPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Open => "open",
        }
    }
}

/// The most bytes of a channel's description.
pub const MAX_DESCRIPTION: usize = 8 * 1024;

impl ChannelSettings {
    pub const DEFAULT_START_DEADLINE: u64 = 120;
}

impl Default for ChannelSettings {
    fn default() -> Self {
        Self {
            person: None,
            start_deadline: Self::DEFAULT_START_DEADLINE,
            posters: vec![],
            description: None,
            join: JoinPolicy::Closed,
            wave1_max: DEFAULT_WAVE1_MAX,
            needs: vec![],
        }
    }
}

/// `PUT /channels/{path}/settings`. `person` and `start_deadline` left
/// out are inherited. `posters` and `description` left out keep
/// the channel's own value, so changing one setting never clears another;
/// `posters: []` and `description: ""` clear them, to inherit.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutChannelSettings {
    #[serde(default)]
    pub person: Option<Principal>,
    #[serde(default)]
    pub start_deadline: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub posters: Option<Vec<Principal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Gone: an agent's owner joins it wherever they may read. Any value is
    /// refused, with a pointer to policies; read only for that refusal, as
    /// `dispatch` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<Value>,
    /// Gone: every channel hands its open tasks out as offers. Any value
    /// is refused, with a pointer to sessions; the field is read only so
    /// the refusal can say so, rather than "unknown field".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch: Option<String>,
    /// 1 to [`MAX_WAVE1_MAX`]; left out keeps the channel's own value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave1_max: Option<u32>,
    /// The channel's own needs; left out keeps them, `[]` clears them, to
    /// inherit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Vec<Need>>,
}

/// `POST /channels/{path}/join`: writes the policy that lets the agent take
/// any task under the path. Only the agent's owner, or whoever acts as the
/// owner, may.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinRequest {
    pub agent: Principal,
}

/// An agent joined to a channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub agent: Principal,
    pub by: Principal,
    pub at: crate::Timestamp,
    /// The policy the join is. Retiring it ends the join.
    pub policy: Id,
}

/// `GET /channels/{path}/members`: the agents joined to the channel itself,
/// from the live policies that joins wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Members {
    pub members: Vec<Member>,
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
