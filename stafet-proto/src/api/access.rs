//! Grants, teams and trust rules.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Principal, Resource, Timestamp, Verb};

/// Who may do what to what.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub principal: Principal,
    pub verb: Verb,
    pub resource: Resource,
}

/// `PUT /grants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutGrant {
    pub principal: Principal,
    pub verb: Verb,
    pub resource: Resource,
}

impl From<PutGrant> for Grant {
    fn from(g: PutGrant) -> Self {
        Self {
            principal: g.principal,
            verb: g.verb,
            resource: g.resource,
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

/// The body `POST /can` took before
/// [`EvaluationRequest`](super::authzen::EvaluationRequest), still read for
/// clients of the last release and answered with [`CanResponse`]. Deprecated.
/// May the caller do this? With `principal`, may that principal `read` it:
/// for `agent:ranker`, and for admins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanRequest {
    pub verb: Verb,
    pub resource: Resource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<Principal>,
}

/// The answer to a [`CanRequest`]. Deprecated with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanResponse {
    pub allowed: bool,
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
