//! Tasks: creating, listing, claiming, and every change to one.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Agent, ApprovalRequest, ChannelPath, Check, HoldKind, Id, Invalid, Labels, Principal, Task,
    TaskState, Timestamp,
};

/// Most tasks in one `POST /tasks/batch`.
pub const MAX_BATCH: usize = 100;

/// `POST /tasks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTask {
    pub channel: ChannelPath,
    #[serde(default)]
    pub title: Option<String>,
    pub text: String,
    /// The assignee; open to offers (`agent:open`) when left out.
    #[serde(default, rename = "for")]
    pub assignee: Option<Principal>,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub needs: Vec<Id>,
    #[serde(default)]
    pub deadline: Option<Timestamp>,
    #[serde(default)]
    pub max_attempts: Option<u32>,
    #[serde(default)]
    pub budget_usd: Option<f64>,
    #[serde(default)]
    pub check: Option<Check>,
    #[serde(default)]
    pub data: Option<Value>,
}

/// `POST /tasks/batch`: all or none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBatch {
    pub channel: ChannelPath,
    pub tasks: Vec<BatchTask>,
}

/// One task in a batch. Its `needs` may name tasks earlier or later in the
/// same batch by `key`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchTask {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    pub text: String,
    #[serde(default, rename = "for")]
    pub assignee: Option<Principal>,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub needs: Vec<NeedRef>,
    #[serde(default)]
    pub deadline: Option<Timestamp>,
    #[serde(default)]
    pub max_attempts: Option<u32>,
    #[serde(default)]
    pub budget_usd: Option<f64>,
    #[serde(default)]
    pub check: Option<Check>,
    #[serde(default)]
    pub data: Option<Value>,
}

/// A need in a batch: an existing task's ID, or `{"key"}` of one in the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NeedRef {
    Id(Id),
    Key { key: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tasks {
    pub tasks: Vec<Task>,
    /// Pass as `after` for the next page.
    #[serde(default)]
    pub next: Option<String>,
}

/// Which states `GET /tasks` lists: open ones unless asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StateFilter {
    #[default]
    Open,
    All,
    Only(TaskState),
}

impl StateFilter {
    pub fn matches(self, s: TaskState) -> bool {
        match self {
            Self::Open => s.is_open(),
            Self::All => true,
            Self::Only(x) => x == s,
        }
    }
}

impl fmt::Display for StateFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open => f.write_str("open"),
            Self::All => f.write_str("all"),
            Self::Only(s) => f.write_str(s.as_str()),
        }
    }
}

impl FromStr for StateFilter {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        match s {
            "open" => Ok(Self::Open),
            "all" => Ok(Self::All),
            _ => serde_json::from_value(Value::String(s.to_owned()))
                .map(Self::Only)
                .map_err(|_| {
                    Invalid::new(format!(
                        "{s:?} is not a state; use open, all, or one of waiting, ready, claimed, blocked, completed, failed, canceled"
                    ))
                }),
        }
    }
}

crate::string_serde!(StateFilter, "a task state, open or all");

/// `GET /tasks`. `label` is `key=value`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TasksQuery {
    #[serde(default)]
    pub under: Option<ChannelPath>,
    #[serde(default)]
    pub state: Option<StateFilter>,
    #[serde(default)]
    pub assignee: Option<Principal>,
    #[serde(default)]
    pub owner: Option<Principal>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub after: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl TasksQuery {
    /// `label` split into key and value.
    pub fn label(&self) -> Result<Option<(&str, &str)>, Invalid> {
        self.label
            .as_deref()
            .map(|l| {
                l.split_once('=')
                    .ok_or_else(|| Invalid::new(format!("label {l:?} should be key=value")))
            })
            .transpose()
    }
}

/// `POST /tasks/claim`: the oldest ready task for any of `agents`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRequest {
    /// Who to claim for; the caller when empty.
    #[serde(default)]
    pub agents: Vec<Principal>,
    /// The runner session claiming. Needed to claim for agents other than
    /// the caller itself; `agents` then names some of the session's, or
    /// none for all of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<Id>,
    #[serde(default)]
    pub id: Option<Id>,
    #[serde(default)]
    pub under: Option<ChannelPath>,
    #[serde(default)]
    pub labels: Labels,
    #[serde(default)]
    pub wait: Option<u64>,
    /// What runs the attempt, when the caller knows. See [`crate::Ran`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// All are `None` when nothing was ready.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClaimResponse {
    pub task: Option<Task>,
    /// The attempt token. Shown once.
    #[serde(default)]
    pub token: Option<super::Redacted>,
    #[serde(default)]
    pub agent: Option<Agent>,
    /// What the task's channel says to whoever works there.
    #[serde(default)]
    pub channel: Option<ClaimedChannel>,
    /// How the agent is to read the task's words. `None` for a person's
    /// claim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<super::policies::Words>,
}

/// A claimed task's channel, as its settings apply: what it is for, and
/// which credentials it needs (the runner holds them, by name).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClaimedChannel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<crate::credentials::Need>,
}

/// `POST /tasks/{id}/renew`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewRequest {
    /// What this attempt has spent so far, in total.
    #[serde(default)]
    pub spent_usd: Option<f64>,
    #[serde(default)]
    pub progress: Option<String>,
    /// What runs the attempt, when the caller knows. See [`crate::Ran`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// A renewal that ends the claim, or one for a claim already ended, is
/// refused with 409 `stale_claim` instead: the one signal to stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewResponse {
    /// `None` for a person's claim, which has no lease.
    pub lease_until: Option<Timestamp>,
}

/// The result of the task's `check`, run by the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckResult {
    pub exit: i32,
}

/// `POST /tasks/{id}/complete`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteRequest {
    pub text: String,
    #[serde(default)]
    pub data: Option<Value>,
    #[serde(default)]
    pub check: Option<CheckResult>,
    /// On by default: refuse (409 `conflict`) while the holder's feed has
    /// unread posts about this task that came during the attempt. The
    /// refusal carries them, whole, and marks them read, so completing
    /// again goes through. `false` completes at once and lists them.
    #[serde(default = "yes")]
    pub if_read: bool,
}

fn yes() -> bool {
    true
}

impl Default for CompleteRequest {
    fn default() -> Self {
        Self {
            text: String::new(),
            data: None,
            check: None,
            if_read: true,
        }
    }
}

/// What `POST /tasks/{id}/complete` answers: the task, and the posts about
/// it that the holder's feed got during the attempt, read or not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Completed {
    #[serde(flatten)]
    pub task: Task,
    #[serde(default)]
    pub posts: Vec<crate::api::route::FeedItem>,
}

/// `POST /tasks/{id}/amend`: the agent that completed or failed a task
/// changes its result. The task stays as it is; the old result stays in
/// the log.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmendRequest {
    pub text: String,
    #[serde(default)]
    pub data: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FailKind {
    Error,
    /// No progress; the runner's own clock.
    Stalled,
    Timeout,
    Check,
}

impl FailKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Stalled => "stalled",
            Self::Timeout => "timeout",
            Self::Check => "check",
        }
    }
}

/// `POST /tasks/{id}/fail`. With `retry`, back to ready until attempts run out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FailRequest {
    pub text: String,
    #[serde(default)]
    pub retry: bool,
    #[serde(default)]
    pub kind: Option<FailKind>,
}

/// `POST /tasks/{id}/pass`: not this agent's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassRequest {
    pub reason: String,
}

/// `POST /tasks/{id}/block`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockRequest {
    pub kind: HoldKind,
    pub text: String,
    /// With `approval`: what is asked for. The hold's text is then made
    /// from it, so a person reads what they would grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<ApprovalRequest>,
}

/// `POST /tasks/{id}/unblock`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnblockRequest {
    #[serde(default)]
    pub text: Option<String>,
}

/// `POST /tasks/{id}/approve`, by a person.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveRequest {
    #[serde(default)]
    pub text: Option<String>,
}

/// Who `assign` gives a task to: a principal, or the channel's person.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AssignTo {
    Person,
    Principal(Principal),
}

impl fmt::Display for AssignTo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Person => f.write_str("person"),
            Self::Principal(p) => p.fmt(f),
        }
    }
}

impl FromStr for AssignTo {
    type Err = Invalid;
    fn from_str(s: &str) -> Result<Self, Invalid> {
        if s == "person" {
            Ok(Self::Person)
        } else {
            s.parse().map(Self::Principal)
        }
    }
}

crate::string_serde!(AssignTo, "a principal, or \"person\"");

/// `POST /tasks/{id}/assign`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignRequest {
    pub to: AssignTo,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /tasks/{id}/needs`: replaces the list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NeedsRequest {
    pub needs: Vec<Id>,
}

/// `POST /tasks/{id}/preempt`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreemptRequest {
    pub reason: String,
}

/// `POST /tasks/{id}/release`, `/cancel` and `/reopen` take [`super::Reason`].
pub type ReleaseRequest = super::Reason;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_refuses_unknown_fields() {
        let ok = r#"{"channel":"web","text":"fix it","for":"agent:web/fixer"}"#;
        let t: CreateTask = serde_json::from_str(ok).unwrap();
        assert_eq!(t.assignee.unwrap().to_string(), "agent:web/fixer");
        let typo = r#"{"channel":"web","text":"fix it","fro":"agent:x"}"#;
        assert!(serde_json::from_str::<CreateTask>(typo).is_err());
    }

    #[test]
    fn batch_needs_by_id_or_key() {
        let id = Id::new(crate::IdKind::Message);
        let j =
            format!(r#"{{"channel":"a","tasks":[{{"text":"x","needs":["{id}",{{"key":"k"}}]}}]}}"#);
        let b: CreateBatch = serde_json::from_str(&j).unwrap();
        assert_eq!(
            b.tasks[0].needs,
            [NeedRef::Id(id), NeedRef::Key { key: "k".into() }]
        );
    }

    #[test]
    fn filters_and_assign_to() {
        assert_eq!("all".parse::<StateFilter>().unwrap(), StateFilter::All);
        assert_eq!(
            "ready".parse::<StateFilter>().unwrap(),
            StateFilter::Only(TaskState::Ready)
        );
        assert!("done".parse::<StateFilter>().is_err());
        assert_eq!("person".parse::<AssignTo>().unwrap(), AssignTo::Person);
        assert!(matches!(
            "user:ada".parse::<AssignTo>().unwrap(),
            AssignTo::Principal(_)
        ));
    }
}
