//! The differences between Stafet and the board that are expected, each
//! with its reason. Written from both sides' docs and code before the
//! oracle first ran, except the last, added after the first 300-seed run
//! found it; anything else the oracle finds is reported as unexpected.
//! docs/16_testing.md lists them for people.

use super::{Class, Op, Res, View};

/// One expected difference.
pub struct Expected {
    pub name: &'static str,
    pub why: &'static str,
    /// Whether the two boards hold different tasks afterwards, so the
    /// rest of the sequence compares nothing useful and stops.
    pub diverges: bool,
    matches: fn(&Op, Option<&View>, &Res, &Res) -> bool,
}

impl Expected {
    /// Whether this entry explains Stafet answering `s` and the board `b`
    /// to `op`, on a task that was `before` on Stafet.
    pub fn explains(&self, op: &Op, before: Option<&View>, s: &Res, b: &Res) -> bool {
        (self.matches)(op, before, s, b)
    }
}

fn state(v: Option<&View>) -> &str {
    v.map_or("", |v| v.state.as_str())
}

fn terminal(v: Option<&View>) -> bool {
    matches!(state(v), "completed" | "failed" | "canceled")
}

const WRONG: Res = Res::Err(Class::WrongState);

/// The list. Order does not matter; the first that explains wins.
pub fn all() -> Vec<Expected> {
    vec![
        Expected {
            name: "unblock_not_blocked",
            why: "the board answers unblock of a task that is not held with the task, unchanged; \
                  Stafet refuses it 409 wrong_state (docs/02)",
            diverges: false,
            matches: |op, before, s, b| {
                matches!(op, Op::Unblock { .. })
                    && state(before) != "blocked"
                    && !terminal(before)
                    && *s == WRONG
                    && *b == Res::Ok
            },
        },
        Expected {
            name: "reopen_open",
            why: "the board answers reopen of an open task with the task, unchanged; Stafet \
                  refuses it 409 wrong_state",
            diverges: false,
            matches: |op, before, s, b| {
                matches!(op, Op::Reopen { .. }) && !terminal(before) && *s == WRONG && *b == Res::Ok
            },
        },
        Expected {
            name: "reopen_completed_or_canceled",
            why: "the board reopens only a failed task (task_finished otherwise); Stafet reopens \
                  any finished task (docs/04)",
            diverges: true,
            matches: |op, before, s, b| {
                matches!(op, Op::Reopen { .. })
                    && matches!(state(before), "completed" | "canceled")
                    && *s == Res::Ok
                    && *b == WRONG
            },
        },
        Expected {
            name: "cancel_failed",
            why: "the board cancels a failed task; Stafet holds failed as finished and refuses \
                  409 wrong_state",
            diverges: true,
            matches: |op, before, s, b| {
                matches!(op, Op::Cancel { .. })
                    && state(before) == "failed"
                    && *s == WRONG
                    && *b == Res::Ok
            },
        },
        Expected {
            name: "owner_blocks_claimed",
            why: "on the board only a claim's holder blocks a claimed task (task_claimed); on \
                  Stafet the owner may, which ends the claim (docs/02)",
            diverges: true,
            matches: |op, before, s, b| {
                matches!(op, Op::OwnerBlock { .. })
                    && state(before) == "claimed"
                    && *s == Res::Ok
                    && *b == WRONG
            },
        },
        Expected {
            name: "assign_keeps_or_ends_claim",
            why: "the board's assign keeps a claim the task has; Stafet's ends a live claim and \
                  gives the attempt back (docs/04 rule 3)",
            diverges: true,
            matches: |op, before, s, b| {
                matches!(op, Op::Assign { .. })
                    && state(before) == "claimed"
                    && *s == Res::Ok
                    && *b == Res::Ok
            },
        },
        Expected {
            name: "canceled_need",
            why: "the board refuses a need that was canceled (invalid_needs: it can never \
                  complete); Stafet takes it and the task waits, as for a failed need",
            diverges: true,
            matches: |op, _, s, b| {
                matches!(op, Op::Create { .. } | Op::SetNeeds { .. })
                    && *s == Res::Ok
                    && *b == Res::Err(Class::Invalid)
            },
        },
        Expected {
            name: "cycle_or_state_first",
            why: "added after the first run: new needs that would make a cycle on a finished \
                  task are refused by both, Stafet for the cycle (400 invalid), the board for \
                  the state (task_finished); nothing changes on either",
            diverges: false,
            matches: |op, before, s, b| {
                matches!(op, Op::SetNeeds { .. })
                    && terminal(before)
                    && *s == Res::Err(Class::Invalid)
                    && *b == WRONG
            },
        },
    ]
}
