//! Grants, teams and trust rules.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Principal, Resource, Timestamp, Verb};

/// Limits on a grant. Only `use` on a secret has them today.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Conditions {
    /// Hosts the proxy may send the secret to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<String>,
    /// Path prefixes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Runner pools that may receive the value; any when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pools: Vec<String>,
    /// Whether the value may be given to the agent itself (`expose: env`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub expose: bool,
    /// Whether a kept secret may go to an agent that is not isolated.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_unisolated: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Who may do what to what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub principal: Principal,
    pub verb: Verb,
    pub resource: Resource,
    #[serde(default)]
    pub conditions: Option<Conditions>,
}

/// `PUT /grants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutGrant {
    pub principal: Principal,
    pub verb: Verb,
    pub resource: Resource,
    #[serde(default)]
    pub conditions: Option<Conditions>,
}

impl From<PutGrant> for Grant {
    fn from(g: PutGrant) -> Self {
        Self {
            principal: g.principal,
            verb: g.verb,
            resource: g.resource,
            conditions: g.conditions,
        }
    }
}

/// `DELETE /grants`: the grant with these three.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteGrant {
    pub principal: Principal,
    pub verb: Verb,
    pub resource: Resource,
}

/// `GET /grants?resource=&principal=`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantsQuery {
    #[serde(default)]
    pub resource: Option<Resource>,
    #[serde(default)]
    pub principal: Option<Principal>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grants {
    pub grants: Vec<Grant>,
}

/// `POST /can`: may the caller do this? With `principal`, may that
/// principal `read` it: for `agent:feed`, which links a post only to an
/// agent that may read it, and for admins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanRequest {
    pub verb: Verb,
    pub resource: Resource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<Principal>,
}

/// `conditions` has one entry per grant that allows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanResponse {
    pub allowed: bool,
    #[serde(default)]
    pub conditions: Vec<Conditions>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub name: Principal,
    pub members: Vec<Principal>,
    pub idp_group: Option<String>,
}

/// `PUT /teams/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutTeam {
    pub members: Vec<Principal>,
    #[serde(default)]
    pub idp_group: Option<String>,
}

/// Maps an outside token to a principal: tokens from `issuer` for
/// `audience` with this `subject` and these `claims` are `principal`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrustRule {
    pub name: String,
    pub issuer: String,
    pub audience: String,
    pub subject: String,
    #[serde(default)]
    pub claims: BTreeMap<String, Value>,
    pub principal: Principal,
    pub updated_at: Timestamp,
}

/// `PUT /trust-rules/{name}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutTrustRule {
    pub issuer: String,
    pub audience: String,
    pub subject: String,
    #[serde(default)]
    pub claims: BTreeMap<String, Value>,
    pub principal: Principal,
}
