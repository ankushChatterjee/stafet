use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ChannelPath, Cursor, DueKind, Hold, Id, Outcome, Principal, Ran, TaskState, Timestamp,
};

/// One fact in the log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: Id,
    pub cursor: Cursor,
    pub channel: ChannelPath,
    pub seq: u64,
    pub kind: EventKind,
    /// The ID the event is about: a message's, a task's, or an agent's name.
    pub subject: String,
    pub actor: Principal,
    #[serde(default, deserialize_with = "crate::id::lenient_session")]
    pub via: Option<Id>,
    pub at: Timestamp,
    #[serde(default)]
    pub data: Value,
}

/// What happened. A follower filters on these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "message.posted")]
    MessagePosted,
    #[serde(rename = "label.set")]
    LabelSet,
    #[serde(rename = "label.removed")]
    LabelRemoved,
    #[serde(rename = "task.created")]
    TaskCreated,
    #[serde(rename = "task.ready")]
    TaskReady,
    #[serde(rename = "task.claimed")]
    TaskClaimed,
    /// The attempt said what runs it, or that this changed.
    #[serde(rename = "task.running")]
    TaskRunning,
    #[serde(rename = "task.released")]
    TaskReleased,
    #[serde(rename = "task.passed")]
    TaskPassed,
    #[serde(rename = "task.assigned")]
    TaskAssigned,
    #[serde(rename = "task.blocked")]
    TaskBlocked,
    #[serde(rename = "task.unblocked")]
    TaskUnblocked,
    #[serde(rename = "task.completed")]
    TaskCompleted,
    #[serde(rename = "task.failed")]
    TaskFailed,
    #[serde(rename = "task.reopened")]
    TaskReopened,
    /// The agent that completed or failed it changed its result.
    #[serde(rename = "task.amended")]
    TaskAmended,
    #[serde(rename = "task.canceled")]
    TaskCanceled,
    #[serde(rename = "task.needs_set")]
    TaskNeedsSet,
    /// A clock fired; the data's `clock` says which.
    #[serde(rename = "task.expired")]
    TaskExpired,
    /// The board's offers for a revision: who, in what order, from when.
    #[serde(rename = "task.offered")]
    TaskOffered,
    /// Nobody allowed claimed it; it is blocked and back with its author.
    #[serde(rename = "task.returned")]
    TaskReturned,
    #[serde(rename = "agent.applied")]
    AgentApplied,
    #[serde(rename = "agent.removed")]
    AgentRemoved,
    /// A channel's own settings changed; the data holds them.
    #[serde(rename = "channel.settings_set")]
    ChannelSettingsSet,
    /// What is shared in a channel changed; the data has each changed name
    /// with its object now, or null.
    #[serde(rename = "channel.resources_set")]
    ChannelResourcesSet,
    /// The channel and all under it take nothing new; its open tasks are
    /// canceled. A later `channel.settings_set` opens it again.
    #[serde(rename = "channel.closed")]
    ChannelClosed,
    /// No longer appended: a join is a policy, and `policy.written` says so.
    #[serde(rename = "channel.joined")]
    ChannelJoined,
    /// A policy was written (made or replaced); the data says its version.
    #[serde(rename = "policy.written")]
    PolicyWritten,
    #[serde(rename = "policy.retired")]
    PolicyRetired,
    /// A kind this crate does not know yet: a newer server's.
    #[serde(other, rename = "unknown")]
    Unknown,
}

impl EventKind {
    pub const ALL: [EventKind; 29] = [
        Self::MessagePosted,
        Self::LabelSet,
        Self::LabelRemoved,
        Self::TaskCreated,
        Self::TaskReady,
        Self::TaskClaimed,
        Self::TaskRunning,
        Self::TaskReleased,
        Self::TaskPassed,
        Self::TaskAssigned,
        Self::TaskBlocked,
        Self::TaskUnblocked,
        Self::TaskCompleted,
        Self::TaskFailed,
        Self::TaskReopened,
        Self::TaskAmended,
        Self::TaskCanceled,
        Self::TaskNeedsSet,
        Self::TaskExpired,
        Self::TaskOffered,
        Self::TaskReturned,
        Self::AgentApplied,
        Self::AgentRemoved,
        Self::ChannelSettingsSet,
        Self::ChannelResourcesSet,
        Self::ChannelClosed,
        Self::ChannelJoined,
        Self::PolicyWritten,
        Self::PolicyRetired,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MessagePosted => "message.posted",
            Self::LabelSet => "label.set",
            Self::LabelRemoved => "label.removed",
            Self::TaskCreated => "task.created",
            Self::TaskReady => "task.ready",
            Self::TaskClaimed => "task.claimed",
            Self::TaskRunning => "task.running",
            Self::TaskReleased => "task.released",
            Self::TaskPassed => "task.passed",
            Self::TaskAssigned => "task.assigned",
            Self::TaskBlocked => "task.blocked",
            Self::TaskUnblocked => "task.unblocked",
            Self::TaskCompleted => "task.completed",
            Self::TaskFailed => "task.failed",
            Self::TaskReopened => "task.reopened",
            Self::TaskAmended => "task.amended",
            Self::TaskCanceled => "task.canceled",
            Self::TaskNeedsSet => "task.needs_set",
            Self::TaskExpired => "task.expired",
            Self::TaskOffered => "task.offered",
            Self::TaskReturned => "task.returned",
            Self::AgentApplied => "agent.applied",
            Self::AgentRemoved => "agent.removed",
            Self::ChannelSettingsSet => "channel.settings_set",
            Self::ChannelResourcesSet => "channel.resources_set",
            Self::ChannelClosed => "channel.closed",
            Self::ChannelJoined => "channel.joined",
            Self::PolicyWritten => "policy.written",
            Self::PolicyRetired => "policy.retired",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_task(self) -> bool {
        self.as_str().starts_with("task.")
    }
}

impl fmt::Display for EventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for EventKind {
    type Err = crate::Invalid;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|k| k.as_str() == s)
            .ok_or_else(|| crate::Invalid::new(format!("{s:?} is not an event kind")))
    }
}

/// Why a claim ended. Each `task.*` event that ends one says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClaimEnd {
    Completed,
    Failed,
    Released,
    Passed,
    Blocked,
    Expired,
    Preempted,
    /// At a renewal, the policies no longer let the agent take the task.
    Refused,
}

/// The data of a `task.*` event: enough that a follower rarely needs a
/// second read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskEventData {
    pub state: TaskState,
    pub assignee: Principal,
    pub epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    /// The claim this change ended, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ClaimEnd>,
    /// On `task.expired`: the clock that fired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<DueKind>,
    /// On `task.claimed`: the account the claim is made for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Principal>,
    /// On `task.claimed` and `task.running`: what runs the attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Ran>,
    /// The task's revision after the change.
    #[serde(default)]
    pub revision: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_round_trip() {
        for k in EventKind::ALL {
            let j = serde_json::to_string(&k).unwrap();
            assert_eq!(j, format!("\"{}\"", k.as_str()));
            assert_eq!(serde_json::from_str::<EventKind>(&j).unwrap(), k);
            assert_eq!(k.as_str().parse::<EventKind>().unwrap(), k);
        }
        let newer: EventKind = serde_json::from_str("\"task.teleported\"").unwrap();
        assert_eq!(newer, EventKind::Unknown);
    }
}
