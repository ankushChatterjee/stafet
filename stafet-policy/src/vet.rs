//! Checking a policy before it is stored, and who may store it.

use std::collections::BTreeSet;

use cedar_policy::{Policy, PolicySet, ValidationMode, Validator};
use serde_json::Value;
use stafet_proto::{ChannelPath, Principal, PrincipalKind};

use crate::schema::schema;

/// Longest policy source.
pub const MAX_SOURCE: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Effect {
    Permit,
    Forbid,
}

/// `take`: may the agent take the task. `obey`: may it treat the words of
/// a hook's task as instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    Take,
    Obey,
}

/// Whom the policy's `principal` scope names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrincipalScope {
    /// No restriction.
    Any,
    /// `principal == Agent::"x"`.
    Agent(Principal),
    /// `principal in User::"x"` or `Svc::"x"`: that account's agents.
    Account(Principal),
    /// `principal in Team::"x"`: agents of the team's accounts.
    Team(Principal),
}

/// What a vetted policy says about itself, for storing and for deciding
/// who may write it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vetted {
    pub effect: Effect,
    pub action: Act,
    pub principal: PrincipalScope,
    /// The path `resource in Channel::"x"` names; `None` is everywhere.
    pub path: Option<ChannelPath>,
    /// Every principal the source names, in its scope or its conditions.
    /// A name something mentions is taken: whoever got it next would
    /// inherit what the policy says of it.
    pub mentions: BTreeSet<Principal>,
}

impl Vetted {
    /// The key to store the policy under.
    pub fn index_key(&self) -> String {
        crate::index_key(self.path.as_ref())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VetError {
    #[error("{0}")]
    Refused(String),
}

fn no<T>(s: impl Into<String>) -> Result<T, VetError> {
    Err(VetError::Refused(s.into()))
}

/// Parse and validate one policy in strict mode against the fixed schema.
pub fn vet(source: &str) -> Result<Vetted, VetError> {
    if source.len() > MAX_SOURCE {
        return no(format!("a policy is at most {MAX_SOURCE} bytes"));
    }
    let set: PolicySet = source
        .parse()
        .map_err(|e: cedar_policy::ParseErrors| VetError::Refused(e.to_string()))?;
    if set.templates().next().is_some() {
        return no("a policy with a slot (`?principal`, `?resource`) is not allowed");
    }
    let mut it = set.policies();
    let (Some(policy), None) = (it.next(), it.next()) else {
        return no("a source holds exactly one policy");
    };
    let result = Validator::new(schema().clone()).validate(&set, ValidationMode::Strict);
    if !result.validation_passed() {
        let msgs: Vec<_> = result.validation_errors().map(|e| e.to_string()).collect();
        return no(format!("does not validate: {}", msgs.join("; ")));
    }
    let json = policy
        .to_json()
        .map_err(|e| VetError::Refused(e.to_string()))?;
    let effect = match json["effect"].as_str() {
        Some("permit") => Effect::Permit,
        Some("forbid") => Effect::Forbid,
        _ => return no("neither permit nor forbid"),
    };
    let action = action_of(&json["action"])?;
    let principal = principal_of(&json["principal"])?;
    let path = path_of(&json["resource"])?;
    for c in json["conditions"].as_array().into_iter().flatten() {
        check_expr(&c["body"])?;
    }
    Ok(Vetted {
        effect,
        action,
        principal,
        path,
        mentions: mentions_of(policy),
    })
}

/// The principals among a policy's entity literals: `Agent::"x"` and the
/// `Actor::"agent:x"` that stands for it are both `agent:x`.
fn mentions_of(policy: &Policy) -> BTreeSet<Principal> {
    policy
        .entity_literals()
        .iter()
        .filter_map(|u| {
            let id = u.id().unescaped();
            let kind = match u.type_name().to_string().as_str() {
                "Actor" => return id.parse().ok(),
                "User" => PrincipalKind::User,
                "Svc" => PrincipalKind::Svc,
                "Team" => PrincipalKind::Team,
                "Agent" => PrincipalKind::Agent,
                "Hook" => PrincipalKind::Hook,
                _ => return None,
            };
            Principal::new(kind, id).ok()
        })
        .collect()
}

fn entity(v: &Value) -> Option<(&str, &str)> {
    Some((v["entity"]["type"].as_str()?, v["entity"]["id"].as_str()?))
}

/// A scope as `(op, entity)`. `is T` alone says no more than the type
/// the action already fixes, so it is "all"; `is T in X` is `in X`.
fn scope_of<'a>(v: &'a Value, ty: &str) -> (Option<&'a str>, Option<(&'a str, &'a str)>) {
    if v["op"].as_str() == Some("is") {
        if v["entity_type"].as_str() != Some(ty) {
            return (None, None);
        }
        return match v.get("in") {
            None => (Some("All"), None),
            Some(i) => (Some("in"), entity(i)),
        };
    }
    (v["op"].as_str(), entity(v))
}

fn action_of(v: &Value) -> Result<Act, VetError> {
    match (v["op"].as_str(), entity(v)) {
        (Some("=="), Some(("Action", "take"))) => Ok(Act::Take),
        (Some("=="), Some(("Action", "obey"))) => Ok(Act::Obey),
        _ => no("the action must be exactly `Action::\"take\"` or `Action::\"obey\"`"),
    }
}

fn principal_of(v: &Value) -> Result<PrincipalScope, VetError> {
    let bad = |e: stafet_proto::Invalid| VetError::Refused(e.to_string());
    match scope_of(v, "Agent") {
        (Some("All"), _) => Ok(PrincipalScope::Any),
        (Some("=="), Some(("Agent", id))) => Ok(PrincipalScope::Agent(
            Principal::new(PrincipalKind::Agent, id).map_err(bad)?,
        )),
        (Some("in"), Some((ty @ ("User" | "Svc"), id))) => {
            let kind = if ty == "User" {
                PrincipalKind::User
            } else {
                PrincipalKind::Svc
            };
            Ok(PrincipalScope::Account(
                Principal::new(kind, id).map_err(bad)?,
            ))
        }
        (Some("in"), Some(("Team", id))) => Ok(PrincipalScope::Team(
            Principal::new(PrincipalKind::Team, id).map_err(bad)?,
        )),
        _ => no("the principal must be unscoped, `== Agent::\"x\"`, or `in` a User, Svc or Team"),
    }
}

fn path_of(v: &Value) -> Result<Option<ChannelPath>, VetError> {
    match scope_of(v, "Task") {
        (Some("All"), _) => Ok(None),
        (Some("in"), Some(("Channel", id))) => id
            .parse()
            .map(Some)
            .map_err(|e: stafet_proto::Invalid| VetError::Refused(e.to_string())),
        _ => no("the resource must be unscoped or `in Channel::\"path\"`"),
    }
}

/// Allow a fixed set of expression forms. `like` is the pattern operator,
/// and extension functions (`ip`, `decimal`, ...) have no use here; both
/// fall out as "not in the list".
fn check_expr(e: &Value) -> Result<(), VetError> {
    let Some(obj) = e.as_object() else {
        return no("unrecognised expression");
    };
    let mut it = obj.iter();
    let (Some((key, body)), None) = (it.next(), it.next()) else {
        return no("unrecognised expression");
    };
    match key.as_str() {
        "Value" | "Var" => Ok(()),
        "like" => no(
            "`like` and other pattern matching are not allowed; a path is matched by whole segments with `in Channel::\"...\"`",
        ),
        "Set" => body
            .as_array()
            .into_iter()
            .flatten()
            .try_for_each(check_expr),
        "Record" => body
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .try_for_each(check_expr),
        "!" | "neg" | "isEmpty" => check_expr(&body["arg"]),
        "." | "has" | "is" => check_expr(&body["left"]),
        "if-then-else" => ["if", "then", "else"]
            .iter()
            .try_for_each(|k| check_expr(&body[*k])),
        "==" | "!=" | "in" | "&&" | "||" | "<" | "<=" | ">" | ">=" | "+" | "-" | "*"
        | "contains" | "containsAll" | "containsAny" | "getTag" | "hasTag" => {
            check_expr(&body["left"])?;
            check_expr(&body["right"])
        }
        other => no(format!("`{other}` is not allowed in a condition")),
    }
}

/// What the person writing a policy may do. The server fills it in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Writer {
    pub admin: bool,
    /// Accounts the writer acts as or manages.
    pub accounts: Vec<Principal>,
    /// Teams the writer's account is in.
    pub teams: Vec<Principal>,
    /// Channel paths the writer holds `manage` on; each covers its subtree.
    pub manages: Vec<ChannelPath>,
}

impl Writer {
    fn manages_path(&self, p: &ChannelPath) -> bool {
        self.manages.iter().any(|m| m.covers(p))
    }
}

/// May `writer` store a policy with this scope? `agent_owner` is the
/// owner of the agent a `principal == Agent::"x"` scope names.
///
/// - A `permit` only for agents of an account the writer acts as or
///   manages: the named agent's owner, or the named account, is one of
///   `accounts`. An unscoped principal is never allowed.
/// - A `permit` for a team's agents only when the writer is in the team
///   and manages the path it names (an everywhere permit has none).
/// - A `forbid` by an admin anywhere, or by whoever manages the path it
///   names.
pub fn may_write(
    v: &Vetted,
    writer: &Writer,
    agent_owner: Option<&Principal>,
) -> Result<(), String> {
    match v.effect {
        Effect::Forbid => match &v.path {
            _ if writer.admin => Ok(()),
            Some(p) if writer.manages_path(p) => Ok(()),
            Some(p) => Err(format!("you do not manage {p}")),
            None => Err("only an admin may forbid everywhere".into()),
        },
        Effect::Permit => match &v.principal {
            PrincipalScope::Any => {
                Err("a permit must name agents: an agent, an account or a team".into())
            }
            PrincipalScope::Agent(a) => match agent_owner {
                Some(o) if writer.accounts.contains(o) => Ok(()),
                _ => Err(format!(
                    "{a} is not an agent of an account you act as or manage"
                )),
            },
            PrincipalScope::Account(acc) if writer.accounts.contains(acc) => Ok(()),
            PrincipalScope::Account(acc) => Err(format!("you do not act as or manage {acc}")),
            PrincipalScope::Team(t) => match &v.path {
                Some(p) if writer.teams.contains(t) && writer.manages_path(p) => Ok(()),
                Some(_) => Err(format!(
                    "a team permit needs you to be in {t} and to manage its path"
                )),
                None => Err("a team permit must name a path".into()),
            },
        },
    }
}
