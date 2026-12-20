//! Answering `session/request_permission` from the agent's policy, with
//! no person at hand: `allow`, `deny`, or `ask`, which blocks the task for
//! a person and ends the attempt.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stafet_proto::ApprovalRequest;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    Allow,
    Deny,
    Ask,
}

/// A rule per ACP tool kind (`read`, `edit`, `delete`, `move`, `search`,
/// `execute`, `think`, `fetch`, `other`), and one for the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub default: Rule,
    #[serde(default)]
    pub kinds: BTreeMap<String, Rule>,
}

impl Default for Policy {
    /// Looking is allowed; anything that changes the world asks.
    fn default() -> Self {
        let kinds = ["read", "search", "think"]
            .into_iter()
            .map(|k| (k.to_owned(), Rule::Allow))
            .collect();
        Self {
            default: Rule::Ask,
            kinds,
        }
    }
}

impl Policy {
    /// The default, with the agent's rules over it: `default` for the
    /// rest, any other key for that tool kind.
    pub fn with_rules(rules: &BTreeMap<String, Rule>) -> Self {
        let mut p = Self::default();
        for (k, r) in rules {
            if k == "default" {
                p.default = *r;
            } else {
                p.kinds.insert(k.clone(), *r);
            }
        }
        p
    }
}

/// What to do with one request.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// Answer with this result.
    Answer(Value),
    /// A person must approve this: block the task and stop, unless one
    /// already has.
    Ask(ApprovalRequest),
}

impl Policy {
    pub fn decide(&self, params: &Value) -> Decision {
        let call = &params["toolCall"];
        let kind = call["kind"].as_str().unwrap_or("other");
        let rule = self.kinds.get(kind).copied().unwrap_or(self.default);
        let wanted: &[&str] = match rule {
            Rule::Allow => &["allow_once", "allow_always"],
            Rule::Deny => &["reject_once", "reject_always"],
            Rule::Ask => {
                // The call's ID differs every time, so it is no part of
                // what is approved.
                let input: serde_json::Map<String, Value> = ["rawInput", "locations"]
                    .into_iter()
                    .filter(|k| !call[*k].is_null())
                    .map(|k| (k.to_owned(), call[k].clone()))
                    .collect();
                return Decision::Ask(ApprovalRequest {
                    kind: kind.to_owned(),
                    title: call["title"].as_str().unwrap_or(kind).to_owned(),
                    input: if input.is_empty() {
                        Value::Null
                    } else {
                        Value::Object(input)
                    },
                });
            }
        };
        Decision::Answer(select(params, wanted))
    }
}

/// The first of the harness's options whose kind is wanted, in that order.
pub fn select(params: &Value, wanted: &[&str]) -> Value {
    let options = params["options"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let pick = wanted.iter().find_map(|w| {
        options
            .iter()
            .find(|o| o["kind"] == *w)
            .and_then(|o| o["optionId"].as_str())
    });
    match pick {
        Some(id) => json!({"outcome": {"outcome": "selected", "optionId": id}}),
        None => cancelled(),
    }
}

pub fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(kind: &str) -> Value {
        json!({"sessionId": "s", "toolCall": {"toolCallId": "t", "title": "rm build", "kind": kind},
               "options": [{"optionId": "y", "name": "Yes", "kind": "allow_once"},
                           {"optionId": "n", "name": "No", "kind": "reject_once"}]})
    }

    #[test]
    fn rules_pick_options_by_kind() {
        let p = Policy::default();
        assert_eq!(
            p.decide(&req("read")),
            Decision::Answer(json!({"outcome": {"outcome": "selected", "optionId": "y"}}))
        );
        assert_eq!(
            p.decide(&req("delete")),
            Decision::Ask(ApprovalRequest {
                kind: "delete".into(),
                title: "rm build".into(),
                input: Value::Null,
            })
        );
        let deny = Policy {
            default: Rule::Deny,
            kinds: BTreeMap::new(),
        };
        assert_eq!(
            deny.decide(&req("edit")),
            Decision::Answer(json!({"outcome": {"outcome": "selected", "optionId": "n"}}))
        );
        let mut no_options = req("read");
        no_options["options"] = json!([]);
        assert_eq!(p.decide(&no_options), Decision::Answer(cancelled()));
    }
}
