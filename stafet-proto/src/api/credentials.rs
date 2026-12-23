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
/// claim, for secrets of the resources in the task's channel. An attempt
/// token gets none: the agent has it.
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
