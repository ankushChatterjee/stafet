//! The objects the API answers with. Their meaning is in `docs/02_protocol.md`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ChannelPath, Id, Principal, Timestamp};

/// Labels on a message: short keys and values, set and removed by `label`.
pub type Labels = BTreeMap<String, String>;

/// One attempt at a task: one session of an agent, from its claim to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AttemptRef {
    pub task: Id,
    pub epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: Id,
    pub channel: ChannelPath,
    pub seq: u64,
    /// The root's ID; a root's own.
    pub thread: Id,
    pub author: Principal,
    /// The runner session the author acted through, if it did.
    #[serde(default, deserialize_with = "crate::id::lenient_session")]
    pub via: Option<Id>,
    /// The task the author was working on, and which attempt at it: what
    /// tells apart sessions of one agent. Absent for anyone else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<AttemptRef>,
    pub text: String,
    pub data: Option<Value>,
    #[serde(default)]
    pub files: Vec<Id>,
    #[serde(default)]
    pub labels: Labels,
    pub at: Timestamp,
    /// Whether the words are instructions to the reading agent, as its
    /// policies have it, or data. `None` when the reader is not an agent.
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

impl Message {
    /// Whether it was written from the thread it is in, by an attempt at
    /// that thread's task or by someone with no attempt: then the author is
    /// this thread's own, not another session with the same name.
    pub fn from_this_thread(&self) -> bool {
        self.attempt.is_none_or(|a| a.task == self.thread)
    }

    /// The author, and the task it wrote from when that is another one:
    /// sessions of one agent share its name.
    pub fn byline(&self) -> String {
        match self.attempt {
            Some(a) if !self.from_this_thread() => {
                format!(
                    "{} (working on {}, attempt {})",
                    self.author, a.task, a.epoch
                )
            }
            _ => self.author.to_string(),
        }
    }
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
    /// The account the claim is made for: the agent's owner. Absent on a
    /// claim made before accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Principal>,
    /// The runner session that holds it; none for an agent or a person
    /// that claims for itself.
    #[serde(default, deserialize_with = "crate::id::lenient_session")]
    pub via: Option<Id>,
    pub epoch: u64,
    pub since: Timestamp,
    /// `None` for a person's claim, which has no lease.
    pub lease_until: Option<Timestamp>,
    /// What this attempt has spent, as its last renewal said.
    #[serde(default)]
    pub spent_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Ran>,
    /// The version of the agent's declaration the claim started with, and
    /// its digest. Absent on a claim made before versions were recorded,
    /// or by a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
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
    #[serde(default, deserialize_with = "crate::id::lenient_session")]
    pub via: Option<Id>,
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
    /// Who made it: the poster, as its author. An agent's tasks are its own.
    pub owner: Principal,
    /// The account at the start of the chain that led to this task, set by
    /// the board and never by a client (`docs/04_tasks.md#origin`). A task
    /// posted by an attempt has the origin of the task the attempt works
    /// on. Absent on a task made before the field: it matches nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Principal>,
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

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// A cap on the claims the agent holds at once, below what its live
    /// sessions' slots allow. Left out: the slots decide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub concurrent: Option<u32>,
    /// Seconds an attempt may run, if limited.
    #[serde(default)]
    pub attempt: Option<u64>,
    #[serde(default)]
    pub budget_usd: Option<f64>,
}

/// Unused (there are no pools, and a repo is a shared resource like any
/// other): read from old declarations, refused when one is applied.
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
    /// Unused: an agent starts in an empty folder. Read from old
    /// declarations, refused when one is applied.
    #[serde(default)]
    pub workspace: Option<String>,
    /// Names of the credentials the agent needs. The runner holds the
    /// values; a session claims for the agent only if it holds every name.
    /// A list of `{name: ...}` objects, as older versions wrote it, reads
    /// as its names.
    #[serde(default, deserialize_with = "credential_names")]
    pub secrets: Vec<String>,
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
    /// SHA-256 over the canonical form of this version's declaration, as
    /// `sha256:` and 64 hex digits (`docs/06_handoff.md#versions`).
    #[serde(default)]
    pub digest: String,
    /// Some live session runs it, or it holds a live claim.
    pub online: bool,
    /// Claims it holds now.
    pub claimed: u32,
    /// The slots of the live sessions that run it (each session's slots
    /// count in full toward every agent it runs). 0: none does.
    #[serde(default)]
    pub capacity: u32,
    pub updated_at: Timestamp,
}

/// `secrets: [NAME]`, also reading the `{name, expose}` objects an older
/// board stored (`expose` is the runner's to decide now, and is dropped).
fn credential_names<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum One {
        Name(String),
        Old { name: String },
    }
    Ok(Vec::<One>::deserialize(d)?
        .into_iter()
        .map(|o| match o {
            One::Name(n) | One::Old { name: n } => n,
        })
        .collect())
}

impl Task {
    /// What someone who just replied in its thread should know, when no
    /// session will act on the words.
    pub fn unheard(&self) -> Option<&'static str> {
        match self.state {
            TaskState::Completed | TaskState::Failed | TaskState::Canceled => Some(
                "nobody works on that task any more, so nobody will act on this: reopen it, or post a new one",
            ),
            TaskState::Blocked => {
                Some("that task is blocked, and a reply does not start it again: unblock it")
            }
            _ => None,
        }
    }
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
            "holder": {"agent": "agent:web/fixer", "via": "ses_0193b2c0f0a07000800000000000000a", "epoch": 2,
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
        assert_eq!(l.concurrent, None, "a cap only when declared");
        assert_eq!(serde_json::to_value(&l).unwrap().get("concurrent"), None);
    }
}
