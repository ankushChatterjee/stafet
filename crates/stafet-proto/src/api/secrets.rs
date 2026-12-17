//! Secrets: stored by the server, released to the runner of a live claim.
//! See `docs/07_secrets.md`.

use serde::{Deserialize, Serialize};

use super::{Redacted, access::Conditions};
use crate::{Id, Principal, Timestamp};

/// Who holds a released value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SecretMode {
    /// The runner keeps it and its proxy uses it.
    #[default]
    Kept,
    /// The agent gets the value as an environment variable.
    Env,
}

/// How the agent is kept apart from its runner, as the runner reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Isolation {
    None,
    Container,
    Sandbox,
}

impl Isolation {
    /// Whether a kept secret may go to this agent without the grant's
    /// `allow_unisolated`.
    pub fn is_isolated(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// A secret named in an agent's declaration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretDecl {
    pub name: String,
    #[serde(default)]
    pub expose: SecretMode,
}

/// `PUT /secrets/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutSecret {
    pub value: Redacted,
    pub owner: Principal,
}

/// A secret as listed: never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    pub name: String,
    pub owner: Principal,
    pub version: u32,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Secrets {
    pub secrets: Vec<SecretInfo>,
}

/// `POST /secrets/{name}/release`, signed by the runner's key in
/// [`RELEASE_DOMAIN`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseRequest {
    pub task: Id,
    pub agent: Principal,
    pub mode: SecretMode,
    pub isolation: Isolation,
    pub nonce: String,
    /// base64url ML-DSA-65 signature.
    pub signature: String,
}

/// The domain the release signature is made in. The signed fields follow
/// it, newline-joined: audience, runner, secret, task, epoch, mode,
/// isolation and nonce.
pub const RELEASE_DOMAIN: &str = "stafet-release-v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    pub value: Redacted,
    pub version: u32,
    /// The grant's limits, for the proxy.
    pub limits: Conditions,
}

/// One request the proxy made with a kept secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecretUse {
    pub method: String,
    pub host: String,
    /// Without its query.
    pub path: String,
    pub status: u16,
    pub at: Timestamp,
}

/// `POST /secrets/{name}/uses`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsesRequest {
    pub task: Id,
    pub uses: Vec<SecretUse>,
    /// Further requests the runner counted but did not list.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// One row of a secret's audit: a release or a refusal, or a use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub at: Timestamp,
    pub secret: String,
    pub version: Option<u32>,
    pub agent: Option<Principal>,
    pub runner: Option<Principal>,
    pub task: Option<Id>,
    pub epoch: Option<u64>,
    pub mode: Option<SecretMode>,
    pub isolation: Option<Isolation>,
    pub allowed: bool,
    /// Why it was refused, or that isolation was waived.
    pub reason: Option<String>,
    #[serde(default)]
    pub uses: Vec<SecretUse>,
    /// Uses past the limits, counted but not listed: the runner's per
    /// report, and the server's per release.
    #[serde(default)]
    pub uses_skipped: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audit {
    pub entries: Vec<AuditEntry>,
}
