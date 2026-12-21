//! Accounts, sessions and agents (`docs/13_runner.md`, `docs/08_identity.md`):
//! when a session is live, which agents it may claim for, and who may apply
//! or remove an agent. Plain functions of what the caller loaded; the
//! database's clock supplies every duration.

use stafet_proto::Principal;

/// Seconds a session may go unseen before the board counts it ended. Longer
/// than the longest claim long-poll, so a runner that waits is still seen.
pub const SESSION_TIMEOUT_SECS: u64 = 120;

/// Whether a session is live: not ended, and seen within the timeout.
/// `idle_secs` is how long ago it was last seen, by the database's clock.
pub fn session_is_live(ended: bool, idle_secs: f64, timeout_secs: u64) -> bool {
    !ended && idle_secs.is_finite() && idle_secs <= timeout_secs as f64
}

/// Whether a session of `account` may claim for an agent owned by `owner`.
/// Only the owning account, and only an account owns: a team-owned agent
/// (one applied before the rework) is claimed for by nobody until it is
/// applied again under an account.
pub fn may_claim(account: &Principal, owner: &Principal) -> bool {
    account.is_account() && account == owner
}

/// Whether `by` acts as `account`: it is that account, or `managed` (the
/// service accounts it holds `manage` on) names it.
fn acts_as(by: &Principal, managed: &[Principal], account: &Principal) -> bool {
    account.is_account() && (by == account || managed.contains(account))
}

/// Whether `by` may apply an agent for `new_owner` where it is now owned by
/// `current` (`None`: not yet applied), or remove it (`new_owner` is then
/// the current owner). The new owner must be an account that `by` is or
/// manages. To change an existing agent `by` must also have been of its
/// current owner; `teams` is for an agent still owned by a team, which its
/// members may take over under an account.
pub fn may_apply(
    by: &Principal,
    teams: &[Principal],
    managed: &[Principal],
    current: Option<&Principal>,
    new_owner: &Principal,
) -> Result<(), &'static str> {
    if !new_owner.is_account() {
        return Err("an agent's owner is a user or a service account");
    }
    if !acts_as(by, managed, new_owner) {
        return Err("apply an agent as its owner, or as an account you manage");
    }
    match current {
        Some(c) if !may_remove(by, teams, managed, c) => Err("the agent belongs to someone else"),
        _ => Ok(()),
    }
}

/// Whether `by` may remove an agent owned by `owner`: it is that account,
/// manages it, or is in the team that still owns the agent.
pub fn may_remove(
    by: &Principal,
    teams: &[Principal],
    managed: &[Principal],
    owner: &Principal,
) -> bool {
    acts_as(by, managed, owner) || teams.contains(owner)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn p(s: &str) -> Principal {
        s.parse().unwrap()
    }

    #[test]
    fn a_session_is_live_until_ended_or_unseen() {
        assert!(session_is_live(false, 0.0, 120));
        assert!(session_is_live(false, 120.0, 120));
        assert!(!session_is_live(false, 120.5, 120));
        assert!(!session_is_live(true, 0.0, 120));
        assert!(!session_is_live(false, f64::NAN, 120));
    }

    proptest! {
        #[test]
        fn liveness_is_monotone_in_idle_time(
            ended in any::<bool>(),
            a in 0.0f64..1e6,
            b in 0.0f64..1e6,
            timeout in 1u64..10_000,
        ) {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            // Once unseen for a time it is not live, it is not live later.
            if !session_is_live(ended, lo, timeout) {
                prop_assert!(!session_is_live(ended, hi, timeout));
            }
            if ended {
                prop_assert!(!session_is_live(true, lo, timeout));
            }
        }

        #[test]
        fn only_the_owning_account_claims(
            kind in 0usize..4,
            name in "[a-z]{1,6}",
            other in "[a-z]{1,6}",
        ) {
            let kinds = ["user", "svc", "team", "agent"];
            let who: Principal = format!("{}:{name}", kinds[kind]).parse().unwrap();
            let theirs: Principal = format!("{}:{other}", kinds[kind]).parse().unwrap();
            let ok = may_claim(&who, &who);
            prop_assert_eq!(ok, kind < 2);
            prop_assert_eq!(may_claim(&who, &theirs), kind < 2 && name == other);
        }
    }

    #[test]
    fn claiming_is_for_the_owning_account_only() {
        assert!(may_claim(&p("user:ada"), &p("user:ada")));
        assert!(may_claim(&p("svc:ci"), &p("svc:ci")));
        assert!(!may_claim(&p("user:ada"), &p("svc:ci")));
        assert!(!may_claim(&p("user:ada"), &p("user:bob")));
        // A team owns nothing now, even for its own member.
        assert!(!may_claim(&p("user:ada"), &p("team:web")));
        assert!(!may_claim(&p("team:web"), &p("team:web")));
    }

    #[test]
    fn applying_needs_the_account_or_manage_on_it() {
        let ada = p("user:ada");
        let ci = p("svc:ci");
        let no: &[Principal] = &[];
        assert!(may_apply(&ada, no, no, None, &ada).is_ok());
        assert!(may_apply(&ada, no, no, None, &p("user:bob")).is_err());
        assert!(may_apply(&ada, no, no, None, &ci).is_err());
        assert!(may_apply(&ada, no, std::slice::from_ref(&ci), None, &ci).is_ok());
        assert!(may_apply(&ada, no, no, None, &p("team:web")).is_err());
        // Changing or removing: also of the current owner.
        assert!(may_apply(&ada, no, no, Some(&p("user:bob")), &ada).is_err());
        assert!(may_apply(&ada, no, std::slice::from_ref(&ci), Some(&ci), &ada).is_ok());
        // A team-owned agent is taken over by a member, under an account.
        let web = p("team:web");
        assert!(may_apply(&ada, std::slice::from_ref(&web), no, Some(&web), &ada).is_ok());
        assert!(may_apply(&ada, no, no, Some(&web), &ada).is_err());
    }

    #[test]
    fn removing_is_for_the_owner_its_manager_or_a_team_that_still_owns_it() {
        let (ada, ci, web) = (p("user:ada"), p("svc:ci"), p("team:web"));
        let no: &[Principal] = &[];
        assert!(may_remove(&ada, no, no, &ada));
        assert!(!may_remove(&ada, no, no, &p("user:bob")));
        assert!(!may_remove(&ada, no, no, &ci));
        assert!(may_remove(&ada, no, std::slice::from_ref(&ci), &ci));
        // A team owner: only its members, and only while a team owns it.
        assert!(may_remove(&ada, std::slice::from_ref(&web), no, &web));
        assert!(!may_remove(&ada, no, no, &web));
        assert!(!may_remove(&ada, std::slice::from_ref(&web), no, &ci));
    }
}
