//! `can()`: the one place a request's permissions are decided. The grants
//! and teams are loaded with the token; the decision itself is a pure
//! function, so a policy engine could replace it without touching callers.

use sqlx::{PgConnection, Row};
use stafet_core::{self as core, Membership};
use stafet_proto::{ChannelPath, Principal, PrincipalKind, Resource, Verb, api::access::Grant};

use crate::{Caller, Error, Result};

/// The team whose members may do anything.
pub const ADMIN_TEAM: &str = "admin";

/// What a principal may do: its teams and every grant that names it, one
/// of its teams, or `everyone`. The decision is `stafet_core::decide`.
#[derive(Debug, Clone)]
pub struct Policy {
    caller: core::Caller,
    teams: Vec<Principal>,
    memberships: Vec<Membership>,
    grants: Vec<Grant>,
}

pub use core::Decision;

impl Policy {
    pub fn new(caller: core::Caller, teams: Vec<Principal>, grants: Vec<Grant>) -> Self {
        let memberships = teams
            .iter()
            .map(|t| Membership {
                team: t.clone(),
                member: caller.principal.clone(),
            })
            .collect();
        Self {
            caller,
            teams,
            memberships,
            grants,
        }
    }

    /// Loads a principal's policy: for checks about someone other than the
    /// caller, such as whether a message's author may instruct its reader.
    pub async fn load(conn: &mut PgConnection, principal: &Principal) -> Result<Self> {
        let row = sqlx::query(
            "select array(select 'team:' || team from team_members where member = $1) as teams,
                coalesce((
                    select jsonb_agg(jsonb_build_object(
                        'principal', g.principal, 'verb', g.verb,
                        'resource', g.resource, 'conditions', g.conditions))
                    from grants g
                    where g.principal = $1 or g.principal = 'everyone'
                       or g.principal in (select 'team:' || team from team_members where member = $1)
                ), '[]') as grants",
        )
        .bind(principal.to_string())
        .fetch_one(conn)
        .await?;
        let teams = row
            .get::<Vec<String>, _>("teams")
            .into_iter()
            .map(|t| t.parse())
            .collect::<Result<Vec<Principal>, _>>()
            .map_err(|e| Error::internal(format!("stored team: {e}")))?;
        let grants = serde_json::from_value(row.get("grants"))?;
        Ok(Self::new(
            core::Caller::new(principal.clone()),
            teams,
            grants,
        ))
    }

    pub fn principal(&self) -> &Principal {
        &self.caller.principal
    }

    pub fn teams(&self) -> &[Principal] {
        &self.teams
    }

    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    pub fn memberships(&self) -> &[Membership] {
        &self.memberships
    }

    /// An attempt token is never an admin: it covers one claim.
    pub fn is_admin(&self) -> bool {
        self.caller.attempt.is_none()
            && self
                .teams
                .iter()
                .any(|t| t.kind() == PrincipalKind::Team && t.name() == ADMIN_TEAM)
    }

    /// An admin may do anything but `instruct`: whose words steer an agent
    /// is the agent's `takes_from`, and nobody else's to widen.
    /// An attempt token manages nothing, whatever its agent may.
    pub fn can(&self, verb: Verb, resource: &Resource) -> Decision {
        if self.caller.attempt.is_some() && verb == Verb::Manage {
            return Decision::default();
        }
        if self.is_admin() && verb != Verb::Instruct {
            return Decision {
                allowed: true,
                conditions: vec![],
            };
        }
        core::decide(
            &self.grants,
            &self.memberships,
            &self.caller,
            verb,
            resource,
        )
    }
}

impl Caller {
    pub fn can(&self, verb: Verb, resource: &Resource) -> bool {
        self.policy.can(verb, resource).allowed
    }

    pub fn decide(&self, verb: Verb, resource: &Resource) -> Decision {
        self.policy.can(verb, resource)
    }

    pub fn is_admin(&self) -> bool {
        self.policy.is_admin()
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn can_on_channel(&self, verb: Verb, channel: &ChannelPath) -> bool {
        self.can(verb, &Resource::Channel(channel.clone()))
    }

    /// Refuses with 404 if the caller may not read `channel`, else with 403
    /// if it may not do `verb` there. A caller who cannot read a thing
    /// cannot learn that it exists.
    pub fn require_on_channel(&self, verb: Verb, channel: &ChannelPath) -> Result<()> {
        if !self.can_on_channel(Verb::Read, channel) {
            return Err(Error::not_found(format!("no channel {channel}")));
        }
        if !self.can_on_channel(verb, channel) {
            return Err(Error::forbidden(format!(
                "{} may not {verb} in {channel}",
                self.principal
            ))
            .with_hint(format!(
                "someone with manage on channel:{channel} can grant it"
            )));
        }
        Ok(())
    }

    pub fn require_admin(&self) -> Result<()> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(Error::forbidden("only an admin may do this")
                .with_hint(format!("admins are the members of team:{ADMIN_TEAM}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use stafet_proto::{Id, IdKind};

    use super::*;

    #[test]
    fn an_attempt_token_manages_nothing() {
        let agent: Principal = "agent:fixer".parse().unwrap();
        let grants = vec![Grant {
            principal: agent.clone(),
            verb: Verb::Manage,
            resource: "channel:web".parse().unwrap(),
            conditions: None,
        }];
        let admin = vec!["team:admin".parse().unwrap()];
        let web: Resource = "channel:web".parse().unwrap();
        let own = Policy::new(
            core::Caller::new(agent.clone()),
            admin.clone(),
            grants.clone(),
        );
        assert!(own.is_admin() && own.can(Verb::Manage, &web).allowed);
        let mut attempt = core::Caller::new(agent);
        attempt.attempt = Some((Id::new(IdKind::Message), 1));
        let p = Policy::new(attempt, admin, grants);
        assert!(!p.is_admin());
        assert!(!p.can(Verb::Manage, &web).allowed);
        assert!(p.can(Verb::Post, &web).allowed);
    }
}
