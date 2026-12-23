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
/// of its teams, or `everyone`. The decision is `stafet_core::decide_acting`.
///
/// An agent or a hook does not act in its own right: it acts with the rights
/// of an account, its owner or its maker ([`Policy::acting_for`]), and never
/// has `manage`.
#[derive(Debug, Clone)]
pub struct Policy {
    caller: core::Caller,
    teams: Vec<Principal>,
    memberships: Vec<Membership>,
    grants: Vec<Grant>,
    /// For an agent or a hook: the account whose rights it has, if any.
    account: Option<Principal>,
    account_teams: Vec<Principal>,
}

pub use core::Decision;

/// The teams of `principal`, and every grant to it, one of its teams or
/// `everyone`. `host` and `use` grants and anything on a secret are unused
/// since the identity rework and never loaded.
pub async fn load_rights(
    conn: &mut PgConnection,
    principal: &Principal,
) -> Result<(Vec<Principal>, Vec<Grant>)> {
    let row = sqlx::query(
        "select array(select 'team:' || team from team_members where member = $1) as teams,
            coalesce((
                select jsonb_agg(jsonb_build_object(
                    'principal', g.principal, 'verb', g.verb,
                    'resource', g.resource))
                from grants g
                where g.verb not in ('host', 'use') and g.resource not like 'secret:%'
                   and (g.principal = $1 or g.principal = 'everyone'
                   or g.principal in (select 'team:' || team from team_members where member = $1))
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
    Ok((teams, grants))
}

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
            account: None,
            account_teams: vec![],
        }
    }

    /// The same policy for a principal that acts for `account` (`None`: for
    /// no account, and so with no rights to read, post or label), given the
    /// account's teams and grants.
    pub fn acting_for(
        mut self,
        account: Option<Principal>,
        account_teams: Vec<Principal>,
        account_grants: Vec<Grant>,
    ) -> Self {
        if let Some(a) = &account {
            self.memberships
                .extend(account_teams.iter().map(|t| Membership {
                    team: t.clone(),
                    member: a.clone(),
                }));
            self.grants.extend(account_grants);
        }
        self.account = account;
        self.account_teams = account_teams;
        self
    }

    /// Loads a principal's own rights: for what is about that principal
    /// itself, such as whether it is one of a channel's posters. For what an agent or a hook may read or post, which is
    /// its account's, use [`Policy::load_acting`].
    pub async fn load_own(conn: &mut PgConnection, principal: &Principal) -> Result<Self> {
        let (teams, grants) = load_rights(conn, principal).await?;
        Ok(Self::new(
            core::Caller::new(principal.clone()),
            teams,
            grants,
        ))
    }

    /// Loads a principal as it acts: an agent or a hook with the rights of
    /// `account` (the caller finds it: `access::accounts::account_of`).
    /// Anyone else is loaded as [`Policy::load_own`].
    pub async fn load_acting(
        conn: &mut PgConnection,
        principal: &Principal,
        account: Option<Principal>,
    ) -> Result<Self> {
        let own = Self::load_own(conn, principal).await?;
        if !core::acts_for_account(principal) {
            return Ok(own);
        }
        match account {
            Some(a) => {
                let (teams, grants) = load_rights(conn, &a).await?;
                Ok(own.acting_for(Some(a), teams, grants))
            }
            None => Ok(own.acting_for(None, vec![], vec![])),
        }
    }

    /// The account this principal acts as: itself, if it is one; for an
    /// agent or a hook, its owner or maker; none for anyone else.
    pub fn account(&self) -> Option<&Principal> {
        if core::acts_for_account(&self.caller.principal) {
            self.account.as_ref()
        } else {
            Some(&self.caller.principal).filter(|p| p.is_account())
        }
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

    /// An attempt token is never an admin: it covers one claim. Nor is an
    /// agent or a hook: it acts with its account's rights, and an admin's
    /// reach to read, post and label is its account's, not its own.
    pub fn is_admin(&self) -> bool {
        let p = &self.caller.principal;
        self.caller.attempt.is_none() && !p.is_agent() && p.kind() != PrincipalKind::Hook && {
            is_admin_team(&self.teams)
        }
    }

    /// An admin may do anything but `instruct`, which no longer decides
    /// anything (policies do) and is still nobody's by standing. An agent
    /// or a hook has its account's rights to read, post and label, an
    /// admin account's included, and never `manage`, whatever it may be
    /// granted and whoever it acts for.
    pub fn can(&self, verb: Verb, resource: &Resource) -> Decision {
        if core::acts_for_account(&self.caller.principal)
            && matches!(verb, Verb::Read | Verb::Post | Verb::Label)
            && self.account.is_some()
            && is_admin_team(&self.account_teams)
        {
            return Decision { allowed: true };
        }
        if self.is_admin() && verb != Verb::Instruct {
            return Decision { allowed: true };
        }
        core::decide_acting(
            &self.grants,
            &self.memberships,
            &self.caller,
            self.account.as_ref(),
            verb,
            resource,
        )
    }
}

fn is_admin_team(teams: &[Principal]) -> bool {
    teams
        .iter()
        .any(|t| t.kind() == PrincipalKind::Team && t.name() == ADMIN_TEAM)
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

    /// Whether it may do `verb` in `channel` and in every channel below, for
    /// what acts on all of them at once.
    pub fn can_on_tree(&self, verb: Verb, channel: &ChannelPath) -> bool {
        self.can_on_channel(verb, channel) && self.can(verb, &Resource::Below(channel.clone()))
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

    fn grant(p: &str, v: Verb, r: &str) -> Grant {
        Grant {
            principal: p.parse().unwrap(),
            verb: v,
            resource: r.parse().unwrap(),
        }
    }

    fn agent_for(account: Option<&str>, attempt: bool, account_teams: &[&str]) -> Policy {
        let mut c = core::Caller::new("agent:fixer".parse().unwrap());
        c.attempt = attempt.then(|| (Id::new(IdKind::Message), 1));
        Policy::new(
            c,
            vec![],
            vec![grant("agent:fixer", Verb::Manage, "channel:web")],
        )
        .acting_for(
            account.map(|a| a.parse().unwrap()),
            account_teams.iter().map(|t| t.parse().unwrap()).collect(),
            vec![grant("user:ada", Verb::Post, "channel:web")],
        )
    }

    #[test]
    fn an_agent_never_manages_and_is_never_an_admin() {
        let web: Resource = "channel:web".parse().unwrap();
        for attempt in [false, true] {
            // Even in the admin team, and with a manage grant of its own.
            let own = Policy::new(
                {
                    let mut c = core::Caller::new("agent:fixer".parse().unwrap());
                    c.attempt = attempt.then(|| (Id::new(IdKind::Message), 1));
                    c
                },
                vec!["team:admin".parse().unwrap()],
                vec![grant("agent:fixer", Verb::Manage, "channel:web")],
            );
            assert!(!own.is_admin());
            assert!(!own.can(Verb::Manage, &web).allowed);
            assert!(!own.can(Verb::Read, &web).allowed, "no account: nothing");
        }
    }

    #[test]
    fn an_agent_has_its_accounts_rights() {
        let web: Resource = "channel:web".parse().unwrap();
        let p = agent_for(Some("user:ada"), true, &[]);
        assert!(p.can(Verb::Post, &web).allowed);
        assert!(!p.can(Verb::Manage, &web).allowed);
        assert!(!p.can(Verb::Read, &"channel:ops".parse().unwrap()).allowed);
        assert_eq!(
            p.account().map(ToString::to_string).as_deref(),
            Some("user:ada")
        );
        // An admin's agent reads, posts and labels anywhere, and still never manages.
        let admin = agent_for(Some("user:ada"), false, &["team:admin"]);
        for v in [Verb::Read, Verb::Post, Verb::Label] {
            assert!(admin.can(v, &"channel:ops".parse().unwrap()).allowed, "{v}");
        }
        assert!(!admin.can(Verb::Manage, &web).allowed && !admin.is_admin());
        // An agent with no account has nothing.
        let none = agent_for(None, false, &[]);
        assert!(!none.can(Verb::Post, &web).allowed && none.account().is_none());
    }
}
