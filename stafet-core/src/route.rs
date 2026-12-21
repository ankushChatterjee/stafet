//! The board's half of routing (`docs/06_handoff.md`): turning a ranker's
//! order of agents into offers that become visible in waves, and deciding
//! what the return clock does when it is due. Pure; the route feature
//! loads what these need and stores what they answer.

use stafet_proto::{Principal, Timestamp};

use crate::capacity::Share;

/// Tunables. Every copy of one install uses the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// Seconds between one wave becoming visible and the next.
    pub wave_secs: u64,
    /// Seconds after the last wave before an unclaimed task goes back.
    pub return_secs: u64,
    /// Longest the return waits while an offered agent is busy.
    pub max_wait_secs: u64,
    /// Longest it waits while no offered agent is online.
    pub offline_wait_secs: u64,
    /// A task with no offers this long after it opened may be claimed by
    /// any agent the gate allows: the ranker is behind or down.
    pub degraded_secs: u64,
    /// Most agents in wave 1.
    pub wave1_max: usize,
    /// Scores within this ratio of a class's top are a tie, and `load`
    /// orders the tie. 1.0: only equal scores tie.
    pub tie_ratio: f64,
    /// What breaks a tie.
    pub load: Load,
}

/// What orders agents whose scores are a tie: how much each already has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Load {
    /// The order given.
    #[default]
    None,
    /// Visible offers on ready tasks the agent has not tried (its feed).
    Feed,
    /// Its feed and the claims it holds.
    All,
}

impl Load {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "feed" => Some(Self::Feed),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            wave_secs: 60,
            return_secs: 60,
            max_wait_secs: 30 * 60,
            offline_wait_secs: 10 * 60,
            degraded_secs: 30,
            wave1_max: WAVE1_MAX,
            tie_ratio: DEFAULT_TIE_RATIO,
            load: Load::All,
        }
    }
}

/// Wave 1 takes agents until their scores add up to this.
pub const WAVE1_MASS: f64 = 0.8;
/// Scores this close to a class's top are a tie (E17).
pub const DEFAULT_TIE_RATIO: f64 = 0.5;
/// Most agents in wave 1.
pub const WAVE1_MAX: usize = 5;
/// An agent scoring under this waits for the last wave.
pub const MIN_SCORE: f64 = 0.05;
/// When the scorer's `other` wins with at least this, nobody here does it.
pub const OTHER_RETURNS: f64 = 0.6;

/// One agent's place in the offers of a revision.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub agent: Principal,
    pub score: f64,
    /// 1 is visible at once.
    pub wave: u32,
}

/// Waves from an order, highest score first (the order is sorted here, so
/// a caller's order does not matter; ties keep the caller's order).
///
/// 1. Wave 1: from the top until the scores add up to [`WAVE1_MASS`], at
///    most [`WAVE1_MAX`], each at least [`MIN_SCORE`].
/// 2. Each later wave: the next agent scoring at least [`MIN_SCORE`].
/// 3. The last wave: everyone left.
pub fn waves(order: &[(Principal, f64)]) -> Vec<Placed> {
    let o: Vec<_> = order
        .iter()
        .map(|(a, s)| (a.clone(), *s, Share::default()))
        .collect();
    waves_tuned(&o, WAVE1_MAX, 1.0)
}

/// [`waves`] with each agent's `load` (what it has, against what it can
/// hold: [`Share`]) and the tunables: scores within `tie_ratio` of the
/// top of their class are equal, and among equals the least loaded goes
/// first (then the order given). A scorer
/// cannot tell identical agents apart: whatever small margin it gives one
/// is a bias that holds for every task, so it must not decide who is
/// offered first. `wave1_max` is the most agents in wave 1.
pub fn waves_tuned(
    order: &[(Principal, f64, Share)],
    wave1_max: usize,
    tie_ratio: f64,
) -> Vec<Placed> {
    let mut sorted: Vec<(Principal, f64, Share)> = order
        .iter()
        .map(|(a, s, l)| {
            (
                a.clone(),
                if s.is_finite() {
                    s.clamp(0.0, 1.0)
                } else {
                    0.0
                },
                *l,
            )
        })
        .collect();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let ratio = if tie_ratio.is_finite() {
        tie_ratio.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let mut i = 0;
    while i < sorted.len() {
        let top = sorted[i].1;
        let mut j = i + 1;
        while j < sorted.len() && sorted[j].1 >= top * ratio {
            j += 1;
        }
        sorted[i..j].sort_by(|x, y| x.2.cmp_load(&y.2));
        i = j;
    }
    let sorted: Vec<(Principal, f64)> = sorted.into_iter().map(|(a, s, _)| (a, s)).collect();
    let mut out = Vec::with_capacity(sorted.len());
    let mut it = sorted.into_iter().peekable();
    let mut mass = 0.0;
    while out.len() < wave1_max && mass < WAVE1_MASS {
        match it.peek() {
            Some((_, s)) if *s >= MIN_SCORE => {
                let (agent, score) = it.next().expect("peeked");
                mass += score;
                out.push(Placed {
                    agent,
                    score,
                    wave: 1,
                });
            }
            _ => break,
        }
    }
    let mut wave = if out.is_empty() { 0 } else { 1 };
    while let Some((_, s)) = it.peek() {
        if *s < MIN_SCORE {
            break;
        }
        let (agent, score) = it.next().expect("peeked");
        wave += 1;
        out.push(Placed { agent, score, wave });
    }
    let rest: Vec<_> = it.collect();
    if !rest.is_empty() {
        wave += 1;
        for (agent, score) in rest {
            out.push(Placed { agent, score, wave });
        }
    }
    out
}

/// Ten years: a later wave's `visible_at` until the return clock opens it.
const HIDDEN_SECS: u64 = 10 * 365 * 24 * 3600;

/// When wave `wave` becomes visible, for offers written at `at`: wave 1
/// at once; a later wave not until the return clock opens it
/// ([`on_return`]), so a wave never opens past an agent that is busy.
pub fn visible_at(at: Timestamp, wave: u32, _t: &Timing) -> Timestamp {
    if wave <= 1 {
        at
    } else {
        at.plus_secs(HIDDEN_SECS)
    }
}

/// When the return clock is next due after a wave opens at `at`:
/// `wave_secs` when another wave waits, else `return_secs`.
pub fn due_after(at: Timestamp, more_waves: bool, t: &Timing) -> Timestamp {
    at.plus_secs(if more_waves {
        t.wave_secs
    } else {
        t.return_secs
    })
}

/// What the return clock of a revision knows when it is due.
#[derive(Debug, Clone, PartialEq)]
pub struct ReturnCheck {
    pub now: Timestamp,
    /// When the first offers were written.
    pub offered_at: Timestamp,
    /// Agents with a visible offer that have not tried it.
    pub visible: Vec<Seen>,
    /// The next wave not yet visible, if any.
    pub next_wave: Option<u32>,
}

/// An offered agent, as the board sees it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub agent: Principal,
    /// Holds as many claims as it may.
    pub busy: bool,
    /// Asked for work in the last 90 s, or holds a live claim.
    pub online: bool,
}

/// What the return clock does.
#[derive(Debug, Clone, PartialEq)]
pub enum OnReturn {
    /// Nobody can take it soon enough: back to the author.
    Return(String),
    /// Wait: check again at this time.
    Wait(Timestamp),
    /// Show the next wave now.
    NextWave(u32),
}

/// The return clock's decision. An offered agent that is busy means
/// wait, up to `max_wait`: it is the one the order picked; offline means
/// wait, briefly, up to `offline_wait`. Otherwise the agents shown had
/// their time: the next wave now, or back to the author after the last.
pub fn on_return(c: &ReturnCheck, t: &Timing) -> OnReturn {
    if c.visible.is_empty() {
        return match c.next_wave {
            Some(w) => OnReturn::NextWave(w),
            None => OnReturn::Return("everyone it was offered to passed or tried it".into()),
        };
    }
    let next = c.now.plus_secs(t.return_secs);
    let busy = c.visible.iter().any(|s| s.busy);
    if busy && c.now < c.offered_at.plus_secs(t.max_wait_secs) {
        return OnReturn::Wait(next);
    }
    let online = c.visible.iter().any(|s| s.online);
    if !online && c.now < c.offered_at.plus_secs(t.offline_wait_secs) {
        return OnReturn::Wait(next);
    }
    if let Some(w) = c.next_wave {
        return OnReturn::NextWave(w);
    }
    let names: Vec<String> = c.visible.iter().map(|s| s.agent.to_string()).collect();
    OnReturn::Return(format!("offered to {}; none claimed it", names.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(n: &str) -> Principal {
        Principal::agent(n).unwrap()
    }

    fn placed(order: &[(&str, f64)]) -> Vec<(String, u32)> {
        let o: Vec<_> = order.iter().map(|(n, s)| (a(n), *s)).collect();
        waves(&o)
            .into_iter()
            .map(|p| (p.agent.name().to_owned(), p.wave))
            .collect()
    }

    #[test]
    fn a_clear_winner_is_wave_one_alone() {
        let w = placed(&[
            ("tester", 0.06),
            ("fixer", 0.91),
            ("reviewer", 0.01),
            ("docs", 0.0),
        ]);
        assert_eq!(
            w,
            vec![
                ("fixer".into(), 1),
                ("tester".into(), 2),
                ("reviewer".into(), 3),
                ("docs".into(), 3)
            ]
        );
    }

    #[test]
    fn a_split_fills_wave_one_to_its_mass_or_the_cap() {
        // 0.4 + 0.3 + 0.2 = 0.9 is the mass: the fourth waits.
        let w = placed(&[("a", 0.4), ("b", 0.3), ("c", 0.2), ("d", 0.1)]);
        assert_eq!(w[..3], [("a".into(), 1), ("b".into(), 1), ("c".into(), 1)]);
        assert_eq!(w[3], ("d".into(), 2));
        // Even scores: the mass takes four of four, the cap stops sooner.
        let even: Vec<_> = ["a", "b", "c", "d", "e", "f", "g", "h"]
            .iter()
            .map(|n| (a(n), 0.125, Share::default()))
            .collect();
        for cap in [3, 5, 8] {
            let n = waves_tuned(&even, cap, 1.0)
                .iter()
                .filter(|p| p.wave == 1)
                .count();
            assert_eq!(n, cap.min(7), "cap {cap}");
        }
        let w = placed(&[("a", 0.25), ("b", 0.25), ("c", 0.25), ("d", 0.25)]);
        assert_eq!(w.iter().filter(|(_, x)| *x == 1).count(), 4);
    }

    #[test]
    fn scores_under_the_floor_wait_for_the_last_wave_together() {
        let w = placed(&[("a", 0.02), ("b", 0.01)]);
        assert_eq!(w, vec![("a".into(), 1), ("b".into(), 1)]);
        let w = placed(&[("a", 0.7), ("b", 0.2), ("c", 0.04), ("d", 0.03)]);
        assert_eq!(
            w,
            vec![
                ("a".into(), 1),
                ("b".into(), 1),
                ("c".into(), 2),
                ("d".into(), 2)
            ]
        );
    }

    /// Each load is `(used, of)`.
    fn placed_tuned(
        order: &[(&str, f64, (u32, u32))],
        cap: usize,
        ratio: f64,
    ) -> Vec<(String, u32)> {
        let o: Vec<_> = order
            .iter()
            .map(|(n, s, (u, c))| (a(n), *s, Share::new(*u, *c)))
            .collect();
        waves_tuned(&o, cap, ratio)
            .into_iter()
            .map(|p| (p.agent.name().to_owned(), p.wave))
            .collect()
    }

    #[test]
    fn near_equal_scores_are_a_tie_the_least_loaded_goes_first() {
        // Eight identical workers: the scorer's label bias, w1 on top.
        let order: Vec<(&str, f64, (u32, u32))> = vec![
            ("w1", 0.158, (3, 1)),
            ("w2", 0.132, (3, 1)),
            ("w3", 0.117, (0, 1)),
            ("w4", 0.124, (2, 1)),
            ("w5", 0.119, (0, 1)),
            ("w6", 0.116, (1, 1)),
            ("w7", 0.116, (0, 1)),
            ("w8", 0.105, (1, 1)),
        ];
        // Today's rule: the bias decides, whatever each has.
        let w = placed_tuned(&order, 3, 1.0);
        assert_eq!(
            w[..3].iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
            ["w1", "w2", "w4"]
        );
        // As a tie, the three with least are wave 1.
        let w = placed_tuned(&order, 3, 0.5);
        let one: Vec<_> = w
            .iter()
            .filter(|x| x.1 == 1)
            .map(|x| x.0.as_str())
            .collect();
        assert_eq!(one, ["w5", "w3", "w7"], "load first, then score");
        // A larger cap offers more of the tie at once.
        let w = placed_tuned(&order, 8, 0.5);
        assert_eq!(w.iter().filter(|x| x.1 == 1).count(), 7);
    }

    #[test]
    fn a_tie_goes_to_the_lower_load_against_capacity() {
        // Equal scores. big holds 3 of 8 (0.375), small 1 of 2 (0.5), idle 0 of 1.
        let w = placed_tuned(
            &[
                ("small", 0.3, (1, 2)),
                ("big", 0.3, (3, 8)),
                ("idle", 0.3, (0, 1)),
            ],
            1,
            1.0,
        );
        assert_eq!(w[0], ("idle".into(), 1));
        let w = placed_tuned(&[("small", 0.3, (1, 2)), ("big", 0.3, (3, 8))], 1, 1.0);
        assert_eq!(w[0], ("big".into(), 1), "more claims, but more room");
        // 2 of 4 and 1 of 2 are the same load: the order given stays.
        let w = placed_tuned(&[("a", 0.3, (2, 4)), ("b", 0.3, (1, 2))], 1, 1.0);
        assert_eq!(w[0], ("a".into(), 1));
    }

    #[test]
    fn a_clear_difference_is_never_a_tie() {
        // 0.7 against 0.1: load does not move the clear winner.
        let w = placed_tuned(
            &[
                ("fixer", 0.7, (9, 1)),
                ("tester", 0.1, (0, 1)),
                ("docs", 0.1, (0, 1)),
            ],
            3,
            0.5,
        );
        assert_eq!(w[0], ("fixer".into(), 1));
        assert!(w[1..].iter().all(|x| x.1 > 1 || x.0 != "fixer"));
    }

    fn check(visible: Vec<Seen>, next_wave: Option<u32>, after: u64) -> OnReturn {
        let t0 = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        on_return(
            &ReturnCheck {
                now: t0.plus_secs(after),
                offered_at: t0,
                visible,
                next_wave,
            },
            &Timing::default(),
        )
    }

    fn seen(busy: bool, online: bool) -> Seen {
        Seen {
            agent: a("fixer"),
            busy,
            online,
        }
    }

    #[test]
    fn busy_waits_until_max_wait() {
        assert!(matches!(
            check(vec![seen(true, true)], None, 120),
            OnReturn::Wait(_)
        ));
        assert!(matches!(
            check(vec![seen(true, true)], None, 1801),
            OnReturn::Return(_)
        ));
    }

    #[test]
    fn offline_waits_briefly_and_free_online_returns() {
        assert!(matches!(
            check(vec![seen(false, false)], None, 120),
            OnReturn::Wait(_)
        ));
        assert!(matches!(
            check(vec![seen(false, false)], None, 601),
            OnReturn::Return(_)
        ));
        assert!(matches!(
            check(vec![seen(false, true)], None, 120),
            OnReturn::Return(_)
        ));
    }

    #[test]
    fn a_busy_pick_holds_the_next_wave_back_and_a_free_one_does_not() {
        assert!(matches!(
            check(vec![seen(true, true)], Some(2), 30),
            OnReturn::Wait(_)
        ));
        assert_eq!(
            check(vec![seen(false, true)], Some(2), 30),
            OnReturn::NextWave(2)
        );
        assert_eq!(
            check(vec![seen(true, true)], Some(2), 1801),
            OnReturn::NextWave(2)
        );
    }

    #[test]
    fn only_wave_one_shows_when_written() {
        let t0 = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let t = Timing::default();
        assert_eq!(visible_at(t0, 1, &t), t0);
        assert!(visible_at(t0, 2, &t) > t0.plus_secs(365 * 24 * 3600));
    }

    #[test]
    fn everyone_passed_opens_the_next_wave_or_returns() {
        assert_eq!(check(vec![], Some(3), 10), OnReturn::NextWave(3));
        assert!(matches!(check(vec![], None, 10), OnReturn::Return(_)));
    }
}
