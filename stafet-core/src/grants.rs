//! Access: one function, [`decide`], over the grants table.

use stafet_proto::{Id, Principal, PrincipalKind, Resource, Verb, api::access::Grant};

/// A verified caller. An attempt token's caller is the agent it acts as,
/// with that agent's own grants: `via` and `attempt` say how it came, and
/// add no rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub principal: Principal,
    pub via: Option<Id>,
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

/// Whether it is allowed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Decision {
    pub allowed: bool,
}

/// May `caller` do `verb` to `resource`?
///
/// A grant applies when its principal is the caller, `everyone`, or a team
/// the caller is in; its resource covers this one (`channel:web` is
/// that channel alone, `channel:web/*` those below it, `channel:*` every one); and its verb is this one, or it is
/// `manage` on a channel and the verb is read, post or label.
///
/// `agent:ranker`, the board's router, reads every channel without a
/// grant, so a channel made after it started is routed too. Only an admin
/// makes its keys, and it gets nothing else this way.
pub fn decide(
    grants: &[Grant],
    memberships: &[Membership],
    caller: &Caller,
    verb: Verb,
    resource: &Resource,
) -> Decision {
    let me = &caller.principal;
    if verb == Verb::Read && is_channel(resource) && caller.attempt.is_none() && *me == ranker() {
        return Decision { allowed: true };
    }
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
                && is_channel(&g.resource))
    };
    Decision {
        allowed: grants
            .iter()
            .any(|g| is_me(&g.principal) && verb_ok(g) && g.resource.covers(resource)),
    }
}

fn is_channel(r: &Resource) -> bool {
    matches!(
        r,
        Resource::Channel(_) | Resource::Below(_) | Resource::AllChannels
    )
}

/// The board's router: `agent:ranker`, a reserved name.
pub fn ranker() -> Principal {
    Principal::agent("ranker").expect("a valid name")
}

/// The board's webhook sender: `agent:sender`, a reserved name.
pub fn sender() -> Principal {
    Principal::agent("sender").expect("a valid name")
}

/// The helper agents the board itself runs. No account owns them, so they
/// keep grants of their own (for `read` and `post`); they never `manage`.
pub fn is_board_helper(p: &Principal) -> bool {
    *p == ranker() || *p == sender()
}

/// Whether `p` acts with an account's rights rather than its own: an
/// agent (an attempt token or its own API key) or a hook.
pub fn acts_for_account(p: &Principal) -> bool {
    (p.is_agent() && !is_board_helper(p)) || p.kind() == PrincipalKind::Hook
}

/// Whether a grant of `verb` may be written to `to`. `read`, `post`,
/// `label` and `manage` go to accounts, teams and `everyone`: an agent or a
/// hook acts with its account's rights, and no agent manages anything.
/// (The board's own helpers hold `read` and `post` grants.) Nobody is
/// granted `instruct`: policies say whose tasks an agent takes, and the
/// grants written before them are not read.
pub fn may_hold(to: &Principal, verb: Verb) -> Result<(), String> {
    if verb == Verb::Instruct {
        return Err(
            "instruct is not granted any more: a policy says whose tasks an agent takes".into(),
        );
    }
    let (agent, hook) = (to.is_agent(), to.kind() == PrincipalKind::Hook);
    let refused = match verb {
        Verb::Manage => agent || hook,
        Verb::Read | Verb::Post | Verb::Label => acts_for_account(to),
        _ => false,
    };
    if !refused {
        return Ok(());
    }
    Err(format!(
        "{to} cannot hold {verb}: {}",
        if verb == Verb::Manage {
            "an agent or a hook never manages anything"
        } else {
            "an agent or a hook acts with its account's rights"
        }
    ))
}

/// May `caller` do `verb` to `resource`, as it acts? A user, a service
/// account, a team's member and the board's helpers act in their own right
/// ([`decide`]). An agent (through an attempt token or its own key) or a
/// hook acts with the rights of `account`, its owner or the one that made
/// it, for `read`, `post` and `label`; with no account it has none, and it
/// never has `manage`. `grants` and `memberships` must hold what `account`
/// is granted, beside the caller's own.
pub fn decide_acting(
    grants: &[Grant],
    memberships: &[Membership],
    caller: &Caller,
    account: Option<&Principal>,
    verb: Verb,
    resource: &Resource,
) -> Decision {
    let me = &caller.principal;
    if verb == Verb::Manage && (me.is_agent() || me.kind() == PrincipalKind::Hook) {
        return Decision::default();
    }
    if acts_for_account(me) && matches!(verb, Verb::Read | Verb::Post | Verb::Label) {
        let Some(account) = account.filter(|a| a.is_account()) else {
            return Decision::default();
        };
        let as_account = Caller {
            principal: account.clone(),
            via: caller.via,
            attempt: None,
        };
        return decide(grants, memberships, &as_account, verb, resource);
    }
    decide(grants, memberships, caller, verb, resource)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(p: &str, v: Verb, r: &str) -> Grant {
        Grant {
            principal: p.parse().unwrap(),
            verb: v,
            resource: r.parse().unwrap(),
        }
    }

    fn can(grants: &[Grant], m: &[Membership], who: &str, v: Verb, r: &str) -> bool {
        let c = Caller::new(who.parse().unwrap());
        decide(grants, m, &c, v, &r.parse().unwrap()).allowed
    }

    #[test]
    fn manage_implies_read_post_label_and_reaches_below_only_with_a_star() {
        let gs = [g("user:ada", Verb::Manage, "channel:web")];
        let below = [g("user:ada", Verb::Manage, "channel:web/*")];
        for v in [Verb::Read, Verb::Post, Verb::Label, Verb::Manage] {
            for (r, one, star) in [
                ("channel:web", true, false),
                ("channel:web/reviews", false, true),
                ("channel:web/a/b", false, true),
                ("channel:web/*", false, true),
                ("channel:webhooks", false, false),
                ("channel:*", false, false),
            ] {
                assert_eq!(can(&gs, &[], "user:ada", v, r), one, "{v} {r}");
                assert_eq!(can(&below, &[], "user:ada", v, r), star, "{v} {r}");
            }
        }
        assert!(!can(&gs, &[], "user:ada", Verb::Read, "channel:webhooks"));
        assert!(!can(&gs, &[], "user:ada", Verb::Instruct, "channel:web"));
        assert!(!can(&gs, &[], "user:bob", Verb::Read, "channel:web"));
    }

    #[test]
    fn the_ranker_reads_every_channel_and_nothing_more() {
        for r in ["channel:swarms/new", "channel:ops/*", "channel:*"] {
            assert!(can(&[], &[], "agent:ranker", Verb::Read, r), "{r}");
        }
        assert!(!can(&[], &[], "agent:ranker", Verb::Post, "channel:ops"));
        assert!(!can(
            &[],
            &[],
            "agent:ranker",
            Verb::Read,
            "agent:web/fixer"
        ));
        assert!(!can(&[], &[], "agent:rankers", Verb::Read, "channel:ops"));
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
        assert!(can(&gs, &m, "user:bob", Verb::Post, "channel:lobby"));
        assert!(!can(&gs, &m, "user:bob", Verb::Post, "channel:lobby/x"));
        assert!(!can(&gs, &m, "user:ada", Verb::Read, "agent:x"));
    }

    #[test]
    fn attempt_callers_act_as_their_agent() {
        let gs = [g("agent:web/fixer", Verb::Post, "channel:web")];
        let c = Caller {
            principal: "agent:web/fixer".parse().unwrap(),
            via: Some(Id::new(stafet_proto::IdKind::Session)),
            attempt: Some((Id::new(stafet_proto::IdKind::Message), 3)),
        };
        let r = "channel:web".parse().unwrap();
        assert!(decide(&gs, &[], &c, Verb::Post, &r).allowed);
        // The account's own grants are not the attempt's.
        let gs = [g("user:ada", Verb::Post, "channel:web")];
        assert!(!decide(&gs, &[], &c, Verb::Post, &r).allowed);
    }

    mod acting {
        use proptest::prelude::*;

        use super::*;

        const WHO: [&str; 6] = [
            "user:ada",
            "user:bo",
            "svc:ci",
            "team:web",
            "everyone",
            "agent:fixer",
        ];
        const WHAT: [&str; 5] = [
            "channel:web",
            "channel:web/*",
            "channel:web/api",
            "channel:*",
            "channel:ops",
        ];
        const READS: [Verb; 3] = [Verb::Read, Verb::Post, Verb::Label];

        fn grants() -> impl Strategy<Value = Vec<Grant>> {
            proptest::collection::vec((0..WHO.len(), 0..Verb::ALL.len(), 0..WHAT.len()), 0..12)
                .prop_map(|v| {
                    v.into_iter()
                        .map(|(p, v, r)| g(WHO[p], Verb::ALL[v], WHAT[r]))
                        .collect()
                })
        }

        fn members() -> impl Strategy<Value = Vec<Membership>> {
            proptest::collection::vec(0..3usize, 0..3).prop_map(|v| {
                v.into_iter()
                    .map(|m| Membership {
                        team: "team:web".parse().unwrap(),
                        member: ["user:ada", "user:bo", "agent:fixer"][m].parse().unwrap(),
                    })
                    .collect()
            })
        }

        fn agent(attempt: bool) -> Caller {
            Caller {
                principal: "agent:fixer".parse().unwrap(),
                via: None,
                attempt: attempt.then(|| (Id::new(stafet_proto::IdKind::Message), 1)),
            }
        }

        proptest! {
            #[test]
            fn an_agent_never_gets_manage(
                gs in grants(), ms in members(), owner in 0..3usize,
                attempt in any::<bool>(), r in 0..WHAT.len(),
            ) {
                let owner: Option<Principal> = ["user:ada", "svc:ci", ""].get(owner)
                    .and_then(|o| o.parse().ok());
                let d = decide_acting(&gs, &ms, &agent(attempt), owner.as_ref(),
                    Verb::Manage, &WHAT[r].parse().unwrap());
                prop_assert!(!d.allowed);
            }

            #[test]
            fn an_agent_gets_what_its_owner_gets(
                gs in grants(), ms in members(), attempt in any::<bool>(),
                v in 0..READS.len(), r in 0..WHAT.len(),
            ) {
                let owner: Principal = "user:ada".parse().unwrap();
                let res: Resource = WHAT[r].parse().unwrap();
                let theirs = decide(&gs, &ms, &Caller::new(owner.clone()), READS[v], &res);
                let mine = decide_acting(&gs, &ms, &agent(attempt), Some(&owner), READS[v], &res);
                prop_assert_eq!(mine, theirs.clone());
                // Its own grants and teams add nothing and take nothing.
                let others: Vec<Grant> = gs.iter()
                    .filter(|x| x.principal != "agent:fixer".parse().unwrap()).cloned().collect();
                let others_ms: Vec<Membership> = ms.iter()
                    .filter(|m| m.member != "agent:fixer".parse().unwrap()).cloned().collect();
                let without = decide_acting(&others, &others_ms, &agent(attempt), Some(&owner),
                    READS[v], &res);
                prop_assert_eq!(without, theirs);
            }

            #[test]
            fn an_agent_with_no_account_gets_nothing(
                gs in grants(), ms in members(), attempt in any::<bool>(),
                v in 0..READS.len(), r in 0..WHAT.len(),
            ) {
                let d = decide_acting(&gs, &ms, &agent(attempt), None, READS[v],
                    &WHAT[r].parse().unwrap());
                prop_assert!(!d.allowed);
                // Nor does a team as its owner: an agent's owner is an account.
                let team: Principal = "team:web".parse().unwrap();
                let d = decide_acting(&gs, &ms, &agent(attempt), Some(&team), READS[v],
                    &WHAT[r].parse().unwrap());
                prop_assert!(!d.allowed);
            }

            #[test]
            fn a_person_is_decided_by_decide(
                gs in grants(), ms in members(), v in 0..Verb::ALL.len(), r in 0..WHAT.len(),
            ) {
                let ada = Caller::new("user:ada".parse().unwrap());
                let res: Resource = WHAT[r].parse().unwrap();
                prop_assert_eq!(
                    decide_acting(&gs, &ms, &ada, None, Verb::ALL[v], &res),
                    decide(&gs, &ms, &ada, Verb::ALL[v], &res)
                );
            }
        }

        #[test]
        fn a_hook_acts_for_its_maker_and_never_manages() {
            let hook = Caller::new("hook:gh".parse().unwrap());
            let gs = [g("user:ada", Verb::Manage, "channel:web")];
            let ada: Principal = "user:ada".parse().unwrap();
            let web: Resource = "channel:web".parse().unwrap();
            assert!(decide_acting(&gs, &[], &hook, Some(&ada), Verb::Post, &web).allowed);
            assert!(!decide_acting(&gs, &[], &hook, Some(&ada), Verb::Manage, &web).allowed);
            assert!(!decide_acting(&gs, &[], &hook, None, Verb::Post, &web).allowed);
        }

        #[test]
        fn the_boards_helpers_keep_their_own_grants_but_never_manage() {
            let gs = [
                g("agent:sender", Verb::Read, "channel:*"),
                g("agent:sender", Verb::Manage, "channel:*"),
            ];
            let c = Caller::new("agent:sender".parse().unwrap());
            let any: Resource = "channel:ops".parse().unwrap();
            assert!(decide_acting(&gs, &[], &c, None, Verb::Read, &any).allowed);
            assert!(!decide_acting(&gs, &[], &c, None, Verb::Manage, &any).allowed);
        }

        #[test]
        fn grants_go_to_accounts_teams_and_everyone() {
            for ok in ["user:ada", "svc:ci", "team:web", "everyone"] {
                for v in [Verb::Read, Verb::Post, Verb::Label, Verb::Manage] {
                    assert!(may_hold(&ok.parse().unwrap(), v).is_ok(), "{ok} {v}");
                }
            }
            for no in ["agent:fixer", "agent:web/fixer", "hook:gh"] {
                for v in [Verb::Read, Verb::Post, Verb::Label, Verb::Manage] {
                    assert!(may_hold(&no.parse().unwrap(), v).is_err(), "{no} {v}");
                }
            }
            // Policies decide what `instruct` did, so nobody is given it.
            for p in [
                "user:ada",
                "team:web",
                "agent:fixer",
                "hook:gh",
                "agent:ranker",
            ] {
                assert!(
                    may_hold(&p.parse().unwrap(), Verb::Instruct).is_err(),
                    "{p}"
                );
            }
            // The board's helpers hold read and post, never manage.
            for h in ["agent:ranker", "agent:sender"] {
                let h: Principal = h.parse().unwrap();
                assert!(may_hold(&h, Verb::Read).is_ok() && may_hold(&h, Verb::Post).is_ok());
                assert!(may_hold(&h, Verb::Manage).is_err());
            }
        }
    }
}
