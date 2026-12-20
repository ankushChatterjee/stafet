# E17: wave cap and load-aware ties

E15 showed eight identical workers served by three: every task's wave 1 was
the same three agents, and the board held each task while they were busy.
E16 showed why those three: the scorer's score for an option is a fixed
function of its key and card, so identical cards differ only by a label
bias (w1 0.158 ... w8 0.105, in every order, on every task).

This compares ways to stop that, on the same burst of tasks, with real
Gemini scores, a real Postgres, `stafet serve` and the ranker as
processes, and eight scripted workers (limit 1 claim each, same card).

## What is varied

| key | meaning |
|---|---|
| `cap` | most agents in wave 1 (`STAFET_ROUTE_WAVE1_MAX`, 3 when run; the default is now 5 and a channel setting) |
| `tie` | scores within this ratio of the class's top are a tie (`STAFET_ROUTE_TIE_RATIO`; 1.0 = only exact ties, today) |
| `load` | how a tie is broken (`STAFET_ROUTE_LOAD`): `none` (the order given), `feed` (visible offers on ready tasks the agent has not tried), `all` (feed plus claims it holds) |

| config | cap | tie | load |
|---|---|---|---|
| C0 baseline | 3 | 1.0 | none |
| C1 larger cap | 8 | 1.0 | none |
| C2 feed tie-break | 3 | 0.5 | feed |
| C3 feed and claims | 3 | 0.5 | all |
| C4 middle | 5 | 0.5 | all |

## Hypotheses, stated before any run

Load: 19 independent tasks (the E15 briefs, durations drawn from E15 run
S's measured ones), posted over 20 s to 8 identical workers.

- **H1** C0 starves: at least 2 of 8 workers claim nothing, and p90
  time-to-claim is over 60 s.
- **H2** C1 removes the starvation: all 8 workers claim, and p90
  time-to-claim is under half of C0's. The cost: each task is offered to 7
  feeds, not 3.
- **H3** C2 (feed count alone) helps but does not remove it: more workers
  used than C0, p90 time-to-claim worse than C1's. A feed count cannot see
  an agent that holds a claim with an empty feed, and tasks whose three
  agents are all busy still wait.
- **H4** C3 beats C2 on p90 time-to-claim, since claims are the busy signal.
- **H5** C4 is within 15% of C1's makespan with 5 offers per task, not 7.
- **H6** (mixed team, no regression) on E8's 40-agent dataset with ground
  truth, C3 loses at most 2 points of correct placement against C0,
  because only near-equal scores form a tie.

Measures: makespan, workers that claimed, time-to-claim (p50, p90, max),
offers per task, and idle-while-waiting: worker-seconds an idle worker
spent while a ready task was unclaimed.

## Results

`e17_swarm`, 34 tasks, 3 seeds (C0: 2, as it takes 8 minutes a run).
Mean, with min to max. The best possible makespan is about 175 s.

| config | makespan s | workers used | wait p90 s | idle while a task waited, worker-s | offers per task |
|---|---|---|---|---|---|
| C0 baseline | 482 (472-493) | 3 | 395 | 2,045 | 3 |
| C1 cap 8 | 245 (230-270) | 7 | 145 | 172 | 7 |
| C2 cap 3, ties by feed | 241 (206-269) | 8 | 121 | 14 | 3 |
| C3 cap 3, ties by feed and claims | 212 (203-228) | 8 | 130 | 37 | 3 |
| C4 cap 5, ties by feed and claims | 220 (191-271) | 8 | 121 | 5 | 5 |

- **H1 held:** C0 used 3 of 8 workers, wait p90 395 s.
- **H2 held in part:** C1's p90 was 145 s, under half of C0's, with 7 offers
  per task. But only 7 workers claimed: wave 1 stops once the scores add up
  to 0.8, which seven agents reach, so the label bias still leaves one out.
- **H3 refuted:** a feed count at cap 3 used all 8 workers and beat C1 on
  wait p90 (121 against 145) and on idle time (14 against 172).
- **H4 not shown:** C3 against C2 is 212 against 241 s, but the ranges
  overlap and so do the wait p90s (130, 121).
- **H5 held:** C4's makespan was 220 s against C1's 245 s, with 5 offers.
- **H6 held:** on E8's 40 agents with ground truth (125 tasks, Gemini,
  seed 1), tuned (cap 3, tie 0.5, load all) and baseline both placed 122 with an
  owner, 3 wrong, 25 person-tasks right, and an owner in wave 1 for all 125.
  Time to the owner's claim: median 0.47 s against 0.75 s, p90 0.96 s
  against 1.63 s, one run each, not explained.

Limits: scripted workers who claim at once, not model-driven ones;
independent tasks; the tie ratio 0.5 was not varied; one seed on E8.
