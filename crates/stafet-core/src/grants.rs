//! Access: one function, [`decide`], over the grants table.

use stafet_proto::{
    Id, Principal, PrincipalKind, Resource, Verb,
    api::access::{Conditions, Grant},
};

/// A verified caller. An attempt token's caller is the agent it acts as,
/// with that agent's own grants: `via` and `attempt` say how it came, and
/// add no rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub principal: Principal,
    pub via: Option<Principal>,
    pub attempt: Option<(Id, u64)>,
}

impl Caller {
    pub fn new(principal: Principal) -> Self {
        Self {
            principal,
            via: None,
            attempt: None,
        }
    }
}

/// `member` is in `team`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Membership {
    pub team: Principal,
    pub member: Principal,
}

/// Whether it is allowed, and the conditions of each grant that allows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Decision {
    pub allowed: bool,
    /// One entry per allowing grant; a grant without conditions gives the
    /// default, which limits nothing.
    pub conditions: Vec<Conditions>,
}

/// May `caller` do `verb` to `resource`?
///
/// A grant applies when its principal is the caller, `everyone`, or a team
/// the caller is in; its resource covers this one (a channel covers its
/// subtree, `channel:*` every channel); and its verb is this one, or it is
/// `manage` on a channel and the verb is read, post or label. Everyone may
/// instruct `agent:inbox`.
pub fn decide(
    grants: &[Grant],
    memberships: &[Membership],
    caller: &Caller,
    verb: Verb,
    resource: &Resource,
) -> Decision {
    let me = &caller.principal;
    let is_me = |p: &Principal| {
        p == me
            || p.kind() == PrincipalKind::Everyone
            || (p.kind() == PrincipalKind::Team
                && memberships.iter().any(|m| m.team == *p && m.member == *me))
    };
    let verb_ok = |g: &Grant| {
        g.verb == verb
            || (g.verb == Verb::Manage
                && matches!(verb, Verb::Read | Verb::Post | Verb::Label)
                && matches!(g.resource, Resource::Channel(_) | Resource::AllChannels))
    };
    let conditions: Vec<Conditions> = grants
        .iter()
        .filter(|g| is_me(&g.principal) && verb_ok(g) && g.resource.covers(resource))
        .map(|g| g.conditions.clone().unwrap_or_default())
        .collect();
    let inbox = verb == Verb::Instruct && *resource == Resource::Agent("inbox".into());
    Decision {
        allowed: inbox || !conditions.is_empty(),
        conditions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(p: &str, v: Verb, r: &str) -> Grant {
        Grant {
            principal: p.parse().unwrap(),
            verb: v,
            resource: r.parse().unwrap(),
            conditions: None,
        }
    }

    fn can(grants: &[Grant], m: &[Membership], who: &str, v: Verb, r: &str) -> bool {
        let c = Caller::new(who.parse().unwrap());
        decide(grants, m, &c, v, &r.parse().unwrap()).allowed
    }

    #[test]
    fn manage_implies_read_post_label_in_the_subtree() {
        let gs = [g("user:ada", Verb::Manage, "channel:web")];
        for v in [Verb::Read, Verb::Post, Verb::Label, Verb::Manage] {
            assert!(can(&gs, &[], "user:ada", v, "channel:web/reviews"), "{v}");
        }
        assert!(!can(&gs, &[], "user:ada", Verb::Read, "channel:webhooks"));
        assert!(!can(&gs, &[], "user:ada", Verb::Instruct, "channel:web"));
        assert!(!can(&gs, &[], "user:bob", Verb::Read, "channel:web"));
    }

    #[test]
    fn manage_on_an_agent_does_not_imply_instruct() {
        let gs = [g("user:ada", Verb::Manage, "agent:web/fixer")];
        assert!(!can(
            &gs,
            &[],
            "user:ada",
            Verb::Instruct,
            "agent:web/fixer"
        ));
    }

    #[test]
    fn all_channels_everyone_and_teams() {
        let gs = [
            g("team:web", Verb::Read, "channel:*"),
            g("everyone", Verb::Post, "channel:lobby"),
        ];
        let m = [Membership {
            team: "team:web".parse().unwrap(),
            member: "user:ada".parse().unwrap(),
        }];
        assert!(can(
            &gs,
            &m,
            "user:ada",
            Verb::Read,
            "channel:anything/deep"
        ));
        assert!(!can(&gs, &m, "user:bob", Verb::Read, "channel:anything"));
        assert!(can(&gs, &m, "user:bob", Verb::Post, "channel:lobby/x"));
        assert!(!can(&gs, &m, "user:ada", Verb::Read, "agent:x"));
    }

    #[test]
    fn inbox_takes_instructions_from_everyone() {
        assert!(can(
            &[],
            &[],
            "hook:pagerduty",
            Verb::Instruct,
            "agent:inbox"
        ));
        assert!(!can(
            &[],
            &[],
            "hook:pagerduty",
            Verb::Instruct,
            "agent:web/fixer"
        ));
    }

    #[test]
    fn attempt_callers_act_as_their_agent() {
        let gs = [g("agent:web/fixer", Verb::Post, "channel:web")];
        let c = Caller {
            principal: "agent:web/fixer".parse().unwrap(),
            via: Some("runner:mbp".parse().unwrap()),
            attempt: Some((Id::new(stafet_proto::IdKind::Message), 3)),
        };
        let r = "channel:web".parse().unwrap();
        assert!(decide(&gs, &[], &c, Verb::Post, &r).allowed);
        // The runner's own grants are not the attempt's.
        let gs = [g("runner:mbp", Verb::Post, "channel:web")];
        assert!(!decide(&gs, &[], &c, Verb::Post, &r).allowed);
    }

    #[test]
    fn conditions_come_from_each_allowing_grant() {
        let mut use_ = g("agent:db", Verb::Use, "secret:GITHUB_TOKEN");
        use_.conditions = Some(Conditions {
            hosts: vec!["api.github.com".into()],
            ..Conditions::default()
        });
        let d = decide(
            &[use_],
            &[],
            &Caller::new("agent:db".parse().unwrap()),
            Verb::Use,
            &"secret:GITHUB_TOKEN".parse().unwrap(),
        );
        assert!(d.allowed);
        assert_eq!(d.conditions[0].hosts, ["api.github.com"]);
    }
}
