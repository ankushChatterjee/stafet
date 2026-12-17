//! The agent directory.

use serde::{Deserialize, Serialize};

use crate::{Agent, AgentCard, AgentRun, AgentSource, Limits, Principal};

/// `PUT /agents/{name}`: registers or replaces an agent's declaration.
/// `takes_from` becomes `instruct` grants.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutAgent {
    pub owner: Principal,
    pub card: AgentCard,
    #[serde(default)]
    pub takes_from: Vec<Principal>,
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
