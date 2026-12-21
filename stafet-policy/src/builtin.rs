//! Policies the server writes for people: the default, the team template
//! and the shorthands. Every name goes through Cedar's escaping.

use stafet_proto::{ChannelPath, Principal, PrincipalKind};

use crate::{
    Error,
    facts::{actor_uid, typed_uid},
    schema::{action, uid},
};

/// The id the default policy has in every decision.
pub const OWN_ID: &str = "builtin:own";
pub const OWN_VERSION: u32 = 1;

/// With nothing written: an agent takes a task its own owner posted and
/// started. Always in scope; a `forbid` still beats it.
pub fn own_policy() -> String {
    format!(
        "permit (principal is Agent, action == {}, resource is Task)\n\
         when {{ principal.owner == resource.author && principal.owner == resource.origin }};",
        action("take")
    )
}

fn want(p: &Principal, kind: PrincipalKind) -> Result<(), Error> {
    if p.kind() == kind {
        Ok(())
    } else {
        Err(Error::Fact(format!("{p} is not a {}", kind.as_str())))
    }
}

/// The agents of a team's accounts take tasks under `path` that the team
/// opened, posted and started. An agent owned by a member counts as the
/// member for `author`.
pub fn team_policy(team: &Principal, path: &ChannelPath) -> Result<String, Error> {
    want(team, PrincipalKind::Team)?;
    let t = typed_uid(team);
    Ok(format!(
        "permit (principal in {t}, action == {}, resource in {})\n\
         when {{ resource.opener in {t} && resource.author in {t} && resource.origin in {t} }};",
        action("take"),
        uid("Channel", path.as_str()),
    ))
}

/// `takes_from` in `agent.yaml`: this agent takes tasks posted by any of
/// `authors`. A team means anyone in it, or an agent one of them owns;
/// any other kind means exactly that actor.
pub fn takes_from_policy(agent: &Principal, authors: &[Principal]) -> Result<String, Error> {
    want(agent, PrincipalKind::Agent)?;
    if authors.is_empty() {
        return Err(Error::Fact("takes_from names nobody".into()));
    }
    let mut tests = Vec::new();
    for a in authors {
        tests.push(match a.kind() {
            PrincipalKind::Everyone => {
                return Err(Error::Fact("takes_from cannot name everyone".into()));
            }
            PrincipalKind::Team => format!("resource.author in {}", typed_uid(a)),
            _ => format!("resource.author == {}", actor_uid(a)),
        });
    }
    Ok(format!(
        "permit (principal == {}, action == {}, resource is Task)\nwhen {{ {} }};",
        typed_uid(agent),
        action("take"),
        tests.join(" || ")
    ))
}

/// `stafet join`: this agent takes any task under `path`.
pub fn join_policy(agent: &Principal, path: &ChannelPath) -> Result<String, Error> {
    want(agent, PrincipalKind::Agent)?;
    Ok(format!(
        "permit (principal == {}, action == {}, resource in {});",
        typed_uid(agent),
        action("take"),
        uid("Channel", path.as_str()),
    ))
}

/// A webhook trigger: the agent takes tasks `hook` posts under `path`.
/// Their words are data. With `instructions` a second policy, one per
/// source, lets the agent obey them as well.
pub fn webhook_policies(
    agent: &Principal,
    hook: &Principal,
    path: &ChannelPath,
    instructions: bool,
) -> Result<Vec<String>, Error> {
    want(agent, PrincipalKind::Agent)?;
    want(hook, PrincipalKind::Hook)?;
    let one = |act: &str| {
        format!(
            "permit (principal == {}, action == {}, resource in {})\n\
             when {{ resource.author == {} }};",
            typed_uid(agent),
            action(act),
            uid("Channel", path.as_str()),
            actor_uid(hook),
        )
    };
    let mut v = vec![one("take")];
    if instructions {
        v.push(one("obey"));
    }
    Ok(v)
}
