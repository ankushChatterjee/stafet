//! The OpenID AuthZEN 1.0 access evaluation shapes. Shapes and
//! conversion only; the server speaks HTTP.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::decide::{Decision, PolicyRef, Verdict, Words};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subject {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionName {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Resource {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationRequest {
    pub subject: Subject,
    pub action: ActionName,
    pub resource: Resource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Map<String, Value>>,
}

/// What `context` carries in an answer from this server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResponseContext {
    pub reason: String,
    /// The policies that decided it.
    pub deciding: Vec<PolicyRef>,
    /// On a refusal, the policies that applied to the path.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied: Vec<PolicyRef>,
    /// On an allow, how to treat the task's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Words>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationResponse {
    pub decision: bool,
    pub context: ResponseContext,
}

impl From<&Decision> for EvaluationResponse {
    fn from(d: &Decision) -> Self {
        let allow = d.verdict == Verdict::Allow;
        EvaluationResponse {
            decision: allow,
            context: ResponseContext {
                reason: d.reason(),
                deciding: d.deciding.clone(),
                applied: if allow {
                    Vec::new()
                } else {
                    d.in_scope.clone()
                },
                words: allow.then_some(d.words),
            },
        }
    }
}
