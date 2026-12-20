//! The objects the API answers with. Their meaning is in `docs/02_protocol.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ChannelPath, Id, Principal, Timestamp, api::secrets::SecretDecl};

/// Labels on a message: short keys and values, set and removed by `label`.
pub type Labels = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Id,
    pub channel: ChannelPath,
    pub seq: u64,
    /// The root's ID; a root's own.
    pub thread: Id,
    pub author: Principal,
    pub via: Option<Principal>,
    pub text: String,
    pub data: Option<Value>,
    #[serde(default)]
    pub files: Vec<Id>,
    #[serde(default)]
    pub labels: Labels,
    pub at: Timestamp,
    /// Whether the author may instruct the reading agent. `None` when the
    /// reader is not an agent.
    pub trusted: Option<bool>,
    /// The task, on a root that is one.
    pub task: Option<Box<Task>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    /// Some need is not completed.
    Waiting,
    Ready,
    Claimed,
    /// Waits for a person; `hold` says why.
    Blocked,
    Completed,
    Failed,
    Canceled,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Canceled)
    }

    pub fn is_open(self) -> bool {
        !self.is_terminal()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Ready => "ready",
            Self::Claimed => "claimed",
            Self::Blocked => "blocked",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }
}

/// What ran an attempt: the harness, and the model in it. The runner starts
/// it from the agent's declaration; the attempt then says what it really
/// runs, which may differ. Names only, never checked against a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    /// `command` for an agent whose recipe is a command of its own.
    pub harness: Option<String>,
    pub model: Option<String>,
    /// The attempt said its model itself. Otherwise `model` is only what
    /// the agent declares.
    #[serde(default)]
    pub reported: bool,
}

/// The live claim on a task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Holder {
    pub agent: Principal,
    pub via: Option<Principal>,
    pub epoch: u64,
    pub since: Timestamp,
    /// `None` for a person's claim, which has no lease.
    pub lease_until: Option<Timestamp>,
    /// What this attempt has spent, as its last renewal said.
    #[serde(default)]
    pub spent_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Ran>,
}

/// Which clock is due. See `docs/05_clocks.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DueKind {
    Needs,
    Start,
    Lease,
    Attempt,
    Deadline,
}

impl DueKind {
    pub const ALL: [DueKind; 5] = [
        Self::Needs,
        Self::Start,
        Self::Lease,
        Self::Attempt,
        Self::Deadline,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Needs => "needs",
            Self::Start => "start",
            Self::Lease => "lease",
            Self::Attempt => "attempt",
            Self::Deadline => "deadline",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Due {
    pub at: Timestamp,
    pub kind: DueKind,
}

/// A command the runner runs in the workspace before completing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoldKind {
    Question,
    Attempts,
    Deadline,
    Budget,
    Approval,
    /// Nobody allowed claimed it: it is back with its author.
    Returned,
}

/// One thing a harness asked permission to do. An approval grants exactly
/// this: every field must match.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    /// The ACP tool kind, such as `execute`.
    pub kind: String,
    pub title: String,
    /// What the tool was called with, as the harness said.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub input: Value,
}

/// That a person approved something on a task, and what.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    /// The hold's text, as the person was shown it.
    pub asked: String,
    /// What the next run may do, when the hold carried a request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ApprovalRequest>,
    pub by: Principal,
    pub at: Timestamp,
}

/// Why a blocked task waits for a person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hold {
    pub kind: HoldKind,
    pub text: String,
    /// On an `approval` hold from a harness: what is asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ApprovalRequest>,
}

/// How a task ended, or the last time it did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub state: TaskState,
    pub text: String,
    pub data: Option<Value>,
    pub by: Principal,
    pub via: Option<Principal>,
    pub epoch: u64,
    pub at: Timestamp,
    /// What ran the attempt that ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Ran>,
    /// When the agent that ended it last changed its result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amended: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: Id,
    pub channel: ChannelPath,
    /// The first line of `text`, cut to 120 characters, or the title the
    /// poster gave.
    pub title: String,
    /// The task's whole text: its root message's, as posted. Empty for a
    /// task made before the field.
    #[serde(default)]
    pub text: String,
    pub state: TaskState,
    pub owner: Principal,
    pub assignee: Principal,
    pub assigned_by: Principal,
    pub holder: Option<Holder>,
    pub epoch: u64,
    pub attempts: u32,
    pub max_attempts: u32,
    #[serde(default)]
    pub tried: Vec<Principal>,
    #[serde(default)]
    pub needs: Vec<Id>,
    pub deadline: Option<Timestamp>,
    pub due: Option<Due>,
    pub check: Option<Check>,
    pub budget_usd: Option<f64>,
    #[serde(default)]
    pub spent_usd: f64,
    pub hold: Option<Hold>,
    /// What people approved on this task. Cleared by `reopen`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvals: Vec<Approval>,
    pub outcome: Option<Outcome>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Starts at 1 and goes up each time the task opens again after it
    /// was returned, unblocked or reopened. Offers belong to one revision.
    #[serde(default = "one_u64")]
    pub revision: u64,
}

fn one_u64() -> u64 {
    1
}

impl Task {
    /// Attempts a task gets unless it says otherwise.
    pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
}

/// One skill on an agent's card, in A2A's AgentCard shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub examples: Vec<String>,
}

/// What an agent does. The ranker's scorer reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AgentCard {
    pub description: String,
    #[serde(default)]
    pub skills: Vec<Skill>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Claims the agent may hold at once.
    #[serde(default = "one")]
    pub concurrent: u32,
    /// Seconds an attempt may run, if limited.
    #[serde(default)]
    pub attempt: Option<u64>,
    #[serde(default)]
    pub budget_usd: Option<f64>,
}

fn one() -> u32 {
    1
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            concurrent: 1,
            attempt: None,
            budget_usd: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RunsOn {
    #[serde(default)]
    pub pool: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
}

/// How a runner starts the agent. Either `command` or `harness`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AgentRun {
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub secrets: Vec<SecretDecl>,
    #[serde(default)]
    pub runs_on: Option<RunsOn>,
    /// For `harness`: how `stafet acp` answers a permission request, by
    /// ACP tool kind (`read`, `edit`, `execute`, ...) or `default`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub permissions: BTreeMap<String, Permission>,
}

/// The answer to a harness's permission request. `ask` blocks the task for
/// a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Allow,
    Deny,
    Ask,
}

/// The tool kinds ACP names, and `default` for the rest.
pub const PERMISSION_KINDS: [&str; 11] = [
    "default",
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "execute",
    "think",
    "fetch",
    "switch_mode",
    "other",
];

/// Where the declaration came from, pinned. `sha256` is of the folder's
/// contents, since a git commit is usually SHA-1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentSource {
    pub repo: String,
    pub commit: String,
    pub path: String,
    pub sha256: String,
}

/// One thing an agent cares about: every label given (a value may end in
/// `*`), and the channel or a channel below it, when given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Want {
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub channel: Option<ChannelPath>,
}

impl Want {
    /// Whether a post in `channel` with `labels` matches. A want that
    /// names nothing matches nothing.
    pub fn matches(&self, channel: &ChannelPath, labels: &Labels) -> bool {
        if self.labels.is_empty() && self.channel.is_none() {
            return false;
        }
        let channel_ok = self.channel.as_ref().is_none_or(|c| c.covers(channel));
        let labels_ok = self.labels.iter().all(|(k, v)| {
            labels.get(k).is_some_and(|have| match v.strip_suffix('*') {
                Some(prefix) => have.starts_with(prefix),
                None => have == v,
            })
        });
        channel_ok && labels_ok
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agent {
    pub name: Principal,
    pub owner: Principal,
    pub card: AgentCard,
    #[serde(default)]
    pub takes_from: Vec<Principal>,
    /// Labels and channels it cares about: the ranker's rules, and the
    /// agents it always asks the scorer about.
    #[serde(default)]
    pub wants: Vec<Want>,
    #[serde(default)]
    pub limits: Limits,
    pub run: Option<AgentRun>,
    pub source: Option<AgentSource>,
    pub version: u64,
    pub online: bool,
    /// Claims it holds now.
    pub claimed: u32,
    pub updated_at: Timestamp,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn task_json() -> Value {
        json!({
            "id": "msg_0193b2c0f0a07000800000000000000a", "channel": "web", "title": "t",
            "state": "claimed", "owner": "user:ada", "assignee": "agent:web/fixer",
            "assigned_by": "user:ada",
            "holder": {"agent": "agent:web/fixer", "via": "runner:mbp", "epoch": 2,
                       "since": "2026-12-17T08:00:00Z", "lease_until": "2026-12-17T08:05:00Z"},
            "epoch": 2, "attempts": 1, "max_attempts": 3, "tried": [], "needs": [],
            "deadline": null, "due": {"at": "2026-12-17T08:05:00Z", "kind": "lease"},
            "check": null, "budget_usd": null, "spent_usd": 0.0, "hold": null, "outcome": null,
            "created_at": "2026-12-17T08:00:00Z", "updated_at": "2026-12-17T08:00:00Z"
        })
    }

    #[test]
    fn task_round_trips_and_ignores_new_fields() {
        let mut j = task_json();
        let t: Task = serde_json::from_value(j.clone()).unwrap();
        assert_eq!(t.state, TaskState::Claimed);
        assert_eq!(t.due.unwrap().kind, DueKind::Lease);
        j["priority"] = json!(5);
        assert_eq!(serde_json::from_value::<Task>(j).unwrap(), t);
        let back = serde_json::to_value(&t).unwrap();
        assert_eq!(serde_json::from_value::<Task>(back).unwrap(), t);
    }

    #[test]
    fn authored_parts_refuse_typos() {
        assert!(serde_json::from_value::<AgentRun>(json!({"harnes": "claude-code"})).is_err());
        assert!(serde_json::from_value::<Limits>(json!({"concurrent": 2, "budget": 1})).is_err());
        let l: Limits = serde_json::from_value(json!({})).unwrap();
        assert_eq!(l.concurrent, 1);
    }
}
