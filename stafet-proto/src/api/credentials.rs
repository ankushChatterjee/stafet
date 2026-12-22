//! Credentials: the board keeps no value, only the audit of their use. A
//! runner reports each request its proxy was asked to make with a
//! credential; the board stamps it with the time it arrived. See
//! `docs/07_secrets.md`.

use serde::{Deserialize, Serialize};

use super::Redacted;
use crate::{Id, Principal, Timestamp, credentials::Limits};

/// Most uses one report carries.
pub const MAX_USES_PER_REPORT: usize = 500;

/// One request the proxy was asked to make with a credential, and what
/// the runner decided. Never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportedUse {
    pub credential: String,
    pub agent: Principal,
    pub task: Id,
    pub epoch: u64,
    pub host: String,
    pub method: String,
    /// Without its query.
    pub path: String,
    pub allowed: bool,
    /// For a refusal, which check failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `POST /credentials/uses`, by the account whose session the uses ran
/// through.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportUses {
    pub session: Id,
    pub uses: Vec<ReportedUse>,
}

/// `GET /credentials/uses?account=&credential=&agent=&task=&limit=`.
/// Without `account`, an admin sees every account's and anyone else their
/// own.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsesQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Principal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<Principal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<Id>,
    /// At most 1,000, the default 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One row of the audit of use: who used which credential, for what
/// request, and whether the proxy served it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialUse {
    /// When the board received the report, by its clock.
    pub at: Timestamp,
    pub credential: String,
    pub agent: Principal,
    pub account: Principal,
    pub session: Id,
    pub task: Id,
    pub epoch: u64,
    pub host: String,
    pub method: String,
    pub path: String,
    pub allowed: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialUses {
    pub uses: Vec<CredentialUse>,
}

/// What `POST /credentials/uses` answers: how many rows it wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    pub recorded: u64,
}

/// A credential kept in the store beside the board. The board knows all of
/// this and never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    /// Its owner's name for it; another account may have one of the same name.
    pub name: String,
    /// Whose it is; the agents of this account may use it.
    pub owner: Principal,
    /// Who else may: agents, accounts (their agents) and teams.
    #[serde(default)]
    pub shared_with: Vec<Principal>,
    #[serde(default)]
    pub limits: Limits,
    /// The agent gets the value itself, and the limits do not apply.
    #[serde(default)]
    pub expose: bool,
    /// The caller's own agents that this name gives this one to. An agent
    /// uses its owner's before a shared one, and none of several shared
    /// ones with the same name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub used_by: Vec<Principal>,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CredentialList {
    pub credentials: Vec<Credential>,
}

/// `PUT /credentials/{name}?owner=`. What is left out keeps its value, so a new
/// value alone needs nothing said again.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutCredential {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_with: Option<Vec<Principal>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expose: Option<bool>,
}

/// Leave to do one thing with one credential at the store, for a minute.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pass {
    pub credential: String,
    /// Its place in the store.
    pub id: String,
    /// The store.
    pub url: String,
    pub pass: Redacted,
}

/// `POST /credentials/passes`, by the account whose session holds the
/// claim. An attempt token gets none: the agent has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskPasses {
    pub session: Id,
    pub task: Id,
    pub epoch: u64,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadPass {
    pub pass: Pass,
    pub limits: Limits,
    pub expose: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Passes {
    pub passes: Vec<ReadPass>,
}
