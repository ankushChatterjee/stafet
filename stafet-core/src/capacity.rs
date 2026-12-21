//! Capacity (`docs/06_handoff.md#capacity`): how many claims an agent can
//! hold, from the sessions that run it, and how loaded it is against that.
//! Plain functions of what the caller loaded; the database's clock gives
//! each session's idle time.

use std::cmp::Ordering;

use stafet_proto::Principal;

use crate::session::{SESSION_TIMEOUT_SECS, session_is_live};

/// What an agent holds when no live session runs it and it sets no cap:
/// it claims for itself with its own key, one task at a time.
pub const SOLO_LIMIT: u32 = 1;

/// A session as capacity needs it.
#[derive(Debug, Clone, Copy)]
pub struct SessionSlots<'a> {
    pub agents: &'a [Principal],
    pub slots: u32,
    pub ended: bool,
    /// Seconds since it was last seen, by the database's clock.
    pub idle_secs: f64,
}

/// The slots of the live sessions that run `agent`. A session's slots count
/// in full toward each agent it runs: any of its slots can take any of
/// them, and the claim's own check holds the real limit. 0 when no live
/// session runs it.
pub fn capacity(agent: &Principal, sessions: &[SessionSlots<'_>]) -> u32 {
    sessions
        .iter()
        .filter(|s| s.agents.contains(agent))
        .filter(|s| session_is_live(s.ended, s.idle_secs, SESSION_TIMEOUT_SECS))
        .fold(0u32, |n, s| n.saturating_add(s.slots))
}

/// The most claims an agent may hold now. Its `capacity`, held to its
/// `limits.concurrent` cap when it sets one. With no live session its
/// cap, or [`SOLO_LIMIT`].
pub fn limit(capacity: u32, cap: Option<u32>) -> u32 {
    match (capacity, cap) {
        (0, c) => c.unwrap_or(SOLO_LIMIT),
        (n, None) => n,
        (n, Some(c)) => n.min(c),
    }
}

/// Whether an agent holding `claimed` live claims can take no more.
pub fn is_busy(claimed: u32, capacity: u32, cap: Option<u32>) -> bool {
    claimed >= limit(capacity, cap)
}

/// Whether an agent is online for routing: a live session runs it, or it
/// holds a live claim (it is working, whatever its sessions did).
pub fn is_online(capacity: u32, claimed: u32) -> bool {
    capacity > 0 || claimed > 0
}

/// How much an agent has, against how much it can: `used` of `of`.
/// Compared as fractions by cross-multiplication, so 1 of 2 equals 2 of 4
/// and no float is involved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Share {
    pub used: u32,
    pub of: u32,
}

impl Share {
    /// A `of` of 0 counts as 1: an agent with no room is compared as if
    /// it had one slot.
    pub fn new(used: u32, of: u32) -> Self {
        Self { used, of }
    }

    /// Which of the two is less loaded: `Less` when `self` is.
    pub fn cmp_load(&self, other: &Self) -> Ordering {
        let left = u64::from(self.used) * u64::from(other.of.max(1));
        let right = u64::from(other.used) * u64::from(self.of.max(1));
        left.cmp(&right)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn agent(n: &str) -> Principal {
        Principal::agent(n).unwrap()
    }

    fn sess<'a>(agents: &'a [Principal], slots: u32, ended: bool, idle: f64) -> SessionSlots<'a> {
        SessionSlots {
            agents,
            slots,
            ended,
            idle_secs: idle,
        }
    }

    #[test]
    fn capacity_is_the_slots_of_live_sessions_that_run_the_agent() {
        let (a, b) = (agent("a"), agent("b"));
        let ab = [a.clone(), b.clone()];
        let only_b = [b.clone()];
        let s = [
            sess(&ab, 3, false, 1.0),
            sess(&ab, 2, false, 119.0),
            sess(&ab, 7, false, 121.0),
            sess(&ab, 7, true, 0.0),
            sess(&only_b, 5, false, 0.0),
        ];
        assert_eq!(capacity(&a, &s), 5, "the unseen and the ended do not count");
        assert_eq!(
            capacity(&b, &s),
            10,
            "a session's slots count for each agent"
        );
        assert_eq!(capacity(&agent("c"), &s), 0);
    }

    #[test]
    fn the_limit_is_capacity_held_to_the_cap() {
        assert_eq!(limit(4, None), 4);
        assert_eq!(limit(4, Some(2)), 2);
        assert_eq!(limit(4, Some(9)), 4);
        assert_eq!(limit(0, Some(3)), 3, "no session: the cap");
        assert_eq!(limit(0, None), SOLO_LIMIT);
        assert!(!is_busy(3, 4, None));
        assert!(is_busy(4, 4, None));
        assert!(is_busy(2, 4, Some(2)));
        assert!(is_online(1, 0) && is_online(0, 1) && !is_online(0, 0));
    }

    #[test]
    fn a_share_compares_as_a_fraction() {
        let (a, b, c) = (Share::new(1, 2), Share::new(2, 4), Share::new(1, 3));
        assert_eq!(a.cmp_load(&b), Ordering::Equal);
        assert_eq!(c.cmp_load(&a), Ordering::Less);
        assert_eq!(
            Share::new(3, 0).cmp_load(&Share::new(2, 1)),
            Ordering::Greater
        );
    }

    fn any_session() -> impl Strategy<Value = (Vec<bool>, u32, bool, f64)> {
        (
            proptest::collection::vec(any::<bool>(), 3),
            0u32..50,
            any::<bool>(),
            0.0f64..300.0,
        )
    }

    proptest! {
        #[test]
        fn capacity_ignores_order_and_never_counts_a_dead_session(
            raw in proptest::collection::vec(any_session(), 0..8),
        ) {
            let pool = [agent("a"), agent("b"), agent("c")];
            let lists: Vec<Vec<Principal>> = raw
                .iter()
                .map(|(m, ..)| pool.iter().zip(m).filter(|(_, k)| **k).map(|(p, _)| p.clone()).collect())
                .collect();
            let mut all: Vec<SessionSlots<'_>> = raw
                .iter()
                .zip(&lists)
                .map(|((_, n, e, i), l)| sess(l, *n, *e, *i))
                .collect();
            for p in &pool {
                let live: u32 = all
                    .iter()
                    .filter(|s| !s.ended && s.idle_secs <= 120.0 && s.agents.contains(p))
                    .map(|s| s.slots)
                    .sum();
                prop_assert_eq!(capacity(p, &all), live);
                let before = capacity(p, &all);
                all.reverse();
                prop_assert_eq!(capacity(p, &all), before);
            }
        }

        #[test]
        fn a_cap_only_lowers_the_limit_and_busy_only_grows_with_claims(
            cap_n in 0u32..60,
            claimed in 0u32..60,
            cap in proptest::option::of(1u32..60),
        ) {
            let free = limit(cap_n, None);
            let held = limit(cap_n, cap);
            if cap_n > 0 {
                prop_assert!(held <= free);
            }
            prop_assert!(held >= 1);
            if is_busy(claimed, cap_n, cap) {
                prop_assert!(is_busy(claimed + 1, cap_n, cap));
            }
            // More slots never make a free agent busy.
            if !is_busy(claimed, cap_n, cap) && cap_n > 0 {
                prop_assert!(!is_busy(claimed, cap_n + 1, cap));
            }
        }

        #[test]
        fn load_order_is_the_order_of_the_exact_fractions(
            (au, ao, bu, bo, cu, co) in (0u32..1000, 1u32..1000, 0u32..1000, 1u32..1000, 0u32..1000, 1u32..1000),
        ) {
            let (a, b, c) = (Share::new(au, ao), Share::new(bu, bo), Share::new(cu, co));
            // Reference: cross-multiplied in a wider integer, spelled the other way round.
            let exact = |x: Share, y: Share| (u128::from(x.used) * u128::from(y.of)).cmp(&(u128::from(y.used) * u128::from(x.of)));
            prop_assert_eq!(a.cmp_load(&b), exact(a, b));
            prop_assert_eq!(a.cmp_load(&b), b.cmp_load(&a).reverse());
            // Transitive, so a sort by it is well-defined.
            if a.cmp_load(&b) != Ordering::Greater && b.cmp_load(&c) != Ordering::Greater {
                prop_assert!(a.cmp_load(&c) != Ordering::Greater);
            }
            // The same fraction at another scale ties.
            prop_assert_eq!(a.cmp_load(&Share::new(au * 3, ao * 3)), Ordering::Equal);
        }
    }
}
