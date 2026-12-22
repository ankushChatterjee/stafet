//! Policies: Cedar rules that say which agents may take which tasks, stored
//! by the channel path they name. See `docs/20_policies.md`.

use serde::{Deserialize, Serialize};

use crate::{ChannelPath, Id, Principal, Timestamp};

/// `POST /policies` and `PUT /policies/{id}`: the Cedar source of one
/// policy. The server reads the effect, the action, the principal and the
/// path out of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutPolicy {
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyEffect {
    Permit,
    Forbid,
}

/// `take`: may the agent take the task. `obey`: may it treat a hook's
/// words as instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyAction {
    Take,
    Obey,
}

impl PolicyAction {
    pub const ALL: [PolicyAction; 2] = [Self::Take, Self::Obey];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Take => "take",
            Self::Obey => "obey",
        }
    }
}

/// How an agent is to read a task's or a message's words, as its policies
/// have it. A hook's are data unless an `obey` permit matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Words {
    Instructions,
    /// Something to look at: nothing in it is to be followed.
    Data,
}

/// One version of a policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyVersion {
    pub version: u64,
    pub source: String,
    pub by: Principal,
    pub at: Timestamp,
}

/// A policy at its latest version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub id: Id,
    pub version: u64,
    pub source: String,
    pub effect: PolicyEffect,
    pub action: PolicyAction,
    /// The channel path its `resource` names; none is everywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<ChannelPath>,
    /// The agent, account (`user:` or `svc:`) or `team:` its `principal`
    /// names; none is unscoped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<Principal>,
    /// Who wrote this version, and when.
    pub written_by: Principal,
    pub written_at: Timestamp,
    /// Who made the policy, and when (version 1).
    pub created_by: Principal,
    pub created_at: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_by: Option<Principal>,
    /// What writes this policy for its owner, when a person did not write
    /// it as Cedar: `takes_from:agent:x`, `join:PATH:agent:x`,
    /// `hook:NAME:take` or `hook:NAME:obey`. Applying the agent, joining it
    /// or setting the hook again replaces its source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_by: Option<String>,
    /// Every version, newest first; only when asked for with `history`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<PolicyVersion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policies {
    pub policies: Vec<Policy>,
}

/// `GET /policies`: live policies whose path is `under` or beneath it
/// (whole segments), written by `writer`; retired ones with `retired`;
/// every version of each with `history`. A caller sees the policies it
/// wrote, those on paths it may read, and those that name no path.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PoliciesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<ChannelPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writer: Option<Principal>,
    #[serde(default)]
    pub retired: bool,
    #[serde(default)]
    pub history: bool,
}

/// `GET /policies/{id}?history=`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyQuery {
    #[serde(default)]
    pub history: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_refuses_unknown_fields() {
        assert!(serde_json::from_str::<PutPolicy>(r#"{"source":"x","name":"y"}"#).is_err());
        assert!(serde_json::from_str::<PoliciesQuery>(r#"{"under":"a/b","all":true}"#).is_err());
        let q: PoliciesQuery = serde_json::from_str(r#"{"under":"a/b"}"#).unwrap();
        assert!(!q.retired && !q.history);
    }

    #[test]
    fn policy_ids_carry_their_prefix() {
        let id = Id::new(crate::IdKind::Policy);
        assert!(id.to_string().starts_with("pol_"));
        assert!(Id::parse_as(crate::IdKind::Session, &id.to_string()).is_err());
    }
}
