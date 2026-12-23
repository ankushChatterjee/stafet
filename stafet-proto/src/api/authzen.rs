//! `POST /can`, in the shapes of the OpenID AuthZEN 1.0 access evaluation:
//! may this subject do this to that. One shape for what grants decide
//! (`read`, `post`, `label`, `manage`) and what policies do (`take`,
//! `obey`). See `docs/09_access.md`.

use serde::{Deserialize, Serialize, de::Error as _};
use serde_json::{Map, Value};

use crate::{
    ChannelPath, Id, IdKind, Invalid, Principal, PrincipalKind, Resource, Verb,
    api::{
        access::CanRequest,
        policies::{PolicyAction, Words},
    },
};

/// A subject or a resource. For a principal or a grant's resource, `kind`
/// and `id` are the two halves of `agent:web/fixer` or `channel:web`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entity {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionName {
    pub name: String,
}

/// The request. AuthZEN lets a caller send more than is needed, so fields
/// this server has no use for (`context` among them) are not refused. The
/// facts of a task that does not exist are ([`TaskAsked`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationRequest {
    pub subject: Entity,
    pub action: ActionName,
    pub resource: Entity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Map<String, Value>>,
}

/// What is asked: a grant, or a policy's decision about a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    Grant(Verb),
    Policy(PolicyAction),
}

/// The task a `take` or an `obey` is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskAsked {
    Existing(Id),
    /// One nobody posted yet: `id` is [`NEW_TASK`].
    New(NewTask),
}

/// The `id` of a task that does not exist, whose facts are `properties`.
pub const NEW_TASK: &str = "new";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTask {
    pub channel: ChannelPath,
    pub author: Principal,
    /// The account that started it; without one, the author's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Principal>,
}

impl Entity {
    fn new(kind: &str, id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            id: id.to_owned(),
            properties: None,
        }
    }

    pub fn principal(p: &Principal) -> Self {
        if p.kind() == PrincipalKind::Everyone {
            return Self::new("everyone", "everyone");
        }
        Self::new(p.kind().as_str(), p.name())
    }

    pub fn resource(r: &Resource) -> Self {
        let s = r.to_string();
        let (kind, id) = s.split_once(':').unwrap_or((&s, ""));
        Self::new(kind, id)
    }

    pub fn task(t: &TaskAsked) -> Self {
        match t {
            TaskAsked::Existing(id) => Self::new("task", &id.to_string()),
            TaskAsked::New(n) => Self {
                properties: match serde_json::to_value(n) {
                    Ok(Value::Object(m)) => Some(m),
                    _ => None,
                },
                ..Self::new("task", NEW_TASK)
            },
        }
    }

    pub fn as_principal(&self) -> Result<Principal, Invalid> {
        if self.kind == "everyone" && self.id == "everyone" {
            return Ok(Principal::EVERYONE);
        }
        format!("{}:{}", self.kind, self.id).parse()
    }

    pub fn as_resource(&self) -> Result<Resource, Invalid> {
        format!("{}:{}", self.kind, self.id).parse()
    }

    pub fn as_task(&self) -> Result<TaskAsked, Invalid> {
        if self.kind != "task" {
            return Err(Invalid::new(format!(
                "take and obey are asked about a resource of type \"task\", not {:?}",
                self.kind
            )));
        }
        if self.id == NEW_TASK {
            let facts = Value::Object(self.properties.clone().unwrap_or_default());
            return serde_json::from_value(facts)
                .map(TaskAsked::New)
                .map_err(|e| Invalid::new(format!("the properties of a new task: {e}")));
        }
        // The board knows a real task's facts. Taking no notice of others
        // would answer a question that was not asked.
        if self.properties.is_some() {
            return Err(Invalid::new(format!(
                "properties describe a task that does not exist: use the id {NEW_TASK:?}, or leave them out"
            )));
        }
        Id::parse_as(IdKind::Message, &self.id).map(TaskAsked::Existing)
    }
}

impl EvaluationRequest {
    fn new(subject: &Principal, action: &str, resource: Entity) -> Self {
        Self {
            subject: Entity::principal(subject),
            action: ActionName {
                name: action.to_owned(),
            },
            resource,
            context: None,
        }
    }

    /// May `subject` do `verb` to `resource`, as grants have it?
    pub fn grant(subject: &Principal, verb: Verb, resource: &Resource) -> Self {
        Self::new(subject, verb.as_str(), Entity::resource(resource))
    }

    /// May `agent` take `task`, or treat its words as instructions?
    pub fn policy(agent: &Principal, action: PolicyAction, task: &TaskAsked) -> Self {
        Self::new(agent, action.as_str(), Entity::task(task))
    }

    pub fn asked(&self) -> Result<Asked, Invalid> {
        let name = self.action.name.as_str();
        if let Some(a) = PolicyAction::ALL.into_iter().find(|a| a.as_str() == name) {
            return Ok(Asked::Policy(a));
        }
        name.parse().map(Asked::Grant).map_err(|_| {
            Invalid::new(format!(
                "{name:?} is not an action: they are read, post, label, manage, take and obey"
            ))
        })
    }
}

/// How it was decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Allow,
    /// No grant covers it. For what grants decide.
    NoGrant,
    /// A `forbid` matched.
    Forbidden,
    /// Nothing forbade it, and no `permit` matched.
    NoPermitMatched,
    /// A policy that may forbid it could not be evaluated.
    PolicyError,
}

/// A policy at one version. The default is `builtin:own`, which is why `id`
/// is not an [`Id`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PolicyRef {
    pub id: String,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationContext {
    pub verdict: Verdict,
    /// One line for a person.
    pub reason: String,
    /// The policies that decided it; none for what grants decide, or when
    /// no permit matched.
    pub deciding: Vec<PolicyRef>,
    /// On a policies' refusal, the policies that applied to the path and
    /// the agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied: Vec<PolicyRef>,
    /// How the agent is to read the task's words, when it may take it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<Words>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaluationResponse {
    pub decision: bool,
    pub context: EvaluationContext,
}

/// What `POST /can` reads: the evaluation, or the body from before it,
/// which is deprecated and is told by its `verb`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CanBody {
    Evaluation(Box<EvaluationRequest>),
    Deprecated(CanRequest),
}

impl<'de> Deserialize<'de> for CanBody {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Not `untagged`: that hides which field was wrong.
        let v = Value::deserialize(d)?;
        if v.get("verb").is_some() {
            serde_json::from_value(v).map(Self::Deprecated)
        } else {
            serde_json::from_value(v).map(Self::Evaluation)
        }
        .map_err(D::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn req(v: Value) -> EvaluationRequest {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn a_principal_and_a_resource_are_their_two_halves() {
        for s in ["agent:web/fixer", "user:ada", "svc:ci", "everyone"] {
            let p: Principal = s.parse().unwrap();
            assert_eq!(Entity::principal(&p).as_principal().unwrap(), p);
        }
        for s in [
            "channel:web/x",
            "channel:web/*",
            "channel:*",
            "agent:web/fixer",
            "svc:ci",
        ] {
            let r: Resource = s.parse().unwrap();
            assert_eq!(Entity::resource(&r).as_resource().unwrap(), r);
        }
        let e = Entity::principal(&"agent:web/fixer".parse().unwrap());
        assert_eq!(
            serde_json::to_value(e).unwrap(),
            json!({"type": "agent", "id": "web/fixer"})
        );
    }

    #[test]
    fn a_task_is_an_id_or_the_facts_of_a_new_one_and_never_both() {
        let id = Id::new(IdKind::Message);
        let new = NewTask {
            channel: "web".parse().unwrap(),
            author: "user:bo".parse().unwrap(),
            origin: None,
        };
        for t in [TaskAsked::Existing(id), TaskAsked::New(new)] {
            assert_eq!(Entity::task(&t).as_task().unwrap(), t);
        }
        for bad in [
            json!({"type": "channel", "id": "web"}),
            json!({"type": "task", "id": "new"}),
            json!({"type": "task", "id": "new", "properties": {"channel": "web"}}),
            json!({"type": "task", "id": "new",
                "properties": {"channel": "web", "author": "user:bo", "orgin": "user:x"}}),
            json!({"type": "task", "id": id, "properties": {"author": "user:bo"}}),
            json!({"type": "task", "id": "pol_1"}),
        ] {
            let e: Entity = serde_json::from_value(bad.clone()).unwrap();
            assert!(e.as_task().is_err(), "{bad}");
        }
    }

    #[test]
    fn actions_are_the_grants_verbs_and_the_policies_two() {
        let named = |n: &str| {
            req(
                json!({"subject": {"type": "agent", "id": "a"}, "action": {"name": n},
                "resource": {"type": "task", "id": "x"}, "context": {"time": "now"}}),
            )
            .asked()
        };
        assert_eq!(named("read").unwrap(), Asked::Grant(Verb::Read));
        assert_eq!(named("take").unwrap(), Asked::Policy(PolicyAction::Take));
        assert_eq!(named("obey").unwrap(), Asked::Policy(PolicyAction::Obey));
        assert!(named("fly").unwrap_err().to_string().contains("take"));
    }

    #[test]
    fn the_old_body_is_told_by_its_verb() {
        let old: CanBody =
            serde_json::from_value(json!({"verb": "read", "resource": "channel:web"})).unwrap();
        assert!(matches!(old, CanBody::Deprecated(_)));
        let both = json!({"verb": "read", "resource": "channel:web", "subject": {}});
        assert!(serde_json::from_value::<CanBody>(both).is_err());
        let e = serde_json::from_value::<CanBody>(json!({"action": {"name": "read"}}));
        assert!(e.unwrap_err().to_string().contains("subject"));
    }
}
