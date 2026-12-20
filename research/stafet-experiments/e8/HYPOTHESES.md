# E8: For You routing, stated before the runs

Written 2026-12-19, before any E8 run. Results go in `RESULTS.md` beside
this file; nothing here is edited after a run.

## Setup

The handoff dataset (150 tasks, 40 agents, recorded accept or pass
decisions per agent and task, truth: 125 tasks with owners, 25 for a
person). A real Postgres, `stafet serve` and `stafet helper` (the ranker)
as processes, 40 harness agents that claim with their own keys and act on
the recorded decision after 500 ms, as the Vercel board bench does.
Every task is posted with no `for`. The clocks are shortened for the
run: a wave every 5 s, a return 10 s after the last visible wave.

Arms:

- **G-paced**: Gemini Decision 2, arrivals over 900 s, so the scorer
  stays within 45k tokens a minute.
- **G-burst**: Gemini Decision 2, arrivals over 60 s, as the Vercel board
  bench's W1. The budget cannot cover it: what waits more than 10 s is
  ranked by rules.
- **R**: rules only (each agent's `wants`, from the dataset's `takes`),
  arrivals over 60 s. No model.
- **B**: Vercel board's label pull on `vb serve`, W1, run fresh with the
  bench in `prototypes/handoff/bench`.

## Hypotheses

- **H1 (scorer quality, G-paced).** The scorer's first choice is an owner
  for at least 80% of the 125 owned tasks, and an owner is in wave 1 for
  at least 90%.
- **H2 (rules, R).** An owner is in wave 1 for at least 50% of owned
  tasks. Rules are the fallback, not the method.
- **H3 (other).** On the 25 person tasks, `other` is at least 0.6 for at
  least half. On the 125 owned tasks, it is at least 0.6 for at most 5%.
- **H4 (end to end, G-paced).** At least 110 of 150 tasks end valid
  (completed by an owner), none is stuck at the end, at most 5 are wrong.
- **H5 (against B).** G-paced and G-burst each end with at least 50 more
  valid tasks than B's fresh W1 run.
- **H6 (cost).** Scored tasks cost at most 6,000 input tokens each.
- **H7 (degraded).** G-burst ends with no task stuck: what the budget
  cannot score, rules rank in time.

## What would refute the design

H1 below 60%, or H4 with any task stuck, says the order or the clocks are
wrong. H7 failing says the budget fallback strands work.
