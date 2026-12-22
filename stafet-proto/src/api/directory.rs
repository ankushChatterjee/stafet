//! The agent directory.

use serde::{Deserialize, Serialize};

use crate::{Agent, AgentCard, AgentRun, AgentSource, Limits, Principal, Want};

/// `PUT /agents/{name}`: registers or replaces an agent's declaration.
/// `takes_from` is shorthand for one policy of its owner's: the agent takes
/// the tasks those authors make.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutAgent {
    pub owner: Principal,
    pub card: AgentCard,
    #[serde(default)]
    pub takes_from: Vec<Principal>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wants: Vec<Want>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default)]
    pub run: Option<AgentRun>,
    #[serde(default)]
    pub source: Option<AgentSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Agents {
    pub agents: Vec<Agent>,
}

/// One applied version of an agent's declaration. [`AgentVersions`] lists
/// them newest first; the declaration of the current one is
/// `GET /agents/{name}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentVersion {
    pub version: u64,
    /// `sha256:` and 64 hex digits over the canonical declaration.
    pub digest: String,
    pub by: Principal,
    pub at: crate::Timestamp,
    /// Set when this version is a rollback: the version whose declaration
    /// it copied back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolled_back_to: Option<u64>,
}

/// `GET /agent-versions/{name}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentVersions {
    pub versions: Vec<AgentVersion>,
}

/// `POST /agent-rollbacks/{name}`: applies an earlier declaration again
/// as a new version.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RollbackAgent {
    /// The version to copy back. Left out: the one before the current.
    #[serde(default)]
    pub to: Option<u64>,
}
