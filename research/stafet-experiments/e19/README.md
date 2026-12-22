# E19: the whole system, after the identity and access rework

How the system performs now, and what the rework cost against `main`. The
load and fault experiments of [docs/16](../../../docs/16_testing.md) are run
again on the new build; this page adds the same-day comparison, the cost of
policies, renewals, a `forbid` under work, and the whole path with real
processes.

## Setup

- **Builds.** "New" is a release build of the working tree on
  `identity-access-rework` (48effbc and the uncommitted work on it). "Main"
  is a release build of `main` (b8955e6) from a worktree of its own.
- **One generator for both.** `e3_load` and `e19_bench` drive either server
  over HTTP; `--before` only adds `takes_from: [user:exp]` to the agents,
  which a server from before the rework needs. Runs of the two alternate.
- **The board.** Every run has its own Postgres 17.0 cluster and removes it.
  Ten agents, `agent:load/a0` to `a9`, are owned by `user:exp`, who posts
  the tasks. That is the default an agent takes with no policy written, so
  "0 policies" is a board as it comes. Before, the owner was `team:load`,
  which may no longer own an agent.
- **The workload** of L1 to L6 is as docs/16 has it. 1,600 tasks a second is
  added to the rates, since 800 did not saturate one copy before.
- **The machine**: Apple M2, 8 cores, 8 GB, macOS 26.1. The generator,
  Postgres and the server share it. **It was not idle**: see
  [the background load](#the-background-load).

`e19/run.sh` runs all of it, `e19/summary.py` makes the tables, and the raw
result files are in `e19/results/`.

## Hypotheses and pass lines

Written before the first measured run. L1 to L6 and F1 to F8 keep the lines
docs/16 gives them.

### Against `main`, the same day

By design a claim asks two more queries inside its transaction, a renewal
two, and making a task that names an agent two; completing one asks none.

| # | Hypothesis | Pass |
| --- | --- | --- |
| M1 | At 100 tasks a second the two queries do not show | p99 post-to-claim within 2 ms of main's |
| M2 | Near saturation they do, a little | at the highest rate main sustains, new completes at least 85% of what main does |
| M3 | Event delay (L4) is unchanged | p99 within 3 ms of main's |
| M4 | One request at a time, a claim, a renewal and making a task each cost under 1 ms more; completing a task and posting do not change | median +1.0 ms at most for the first three, +0.3 ms for the others |

### Policies

The gate reads the policies on the task's path whose scope names the agent,
its owner, its owner's teams or nobody; it does not read permits for other
agents. Parsed sets are cached. The crate measured a decision at 41, 46 and
63 µs for 1, 10 and 100 policies.

The mix: of every four policies, two are permits for other agents, one a
permit for the owner's team and one a forbid for anyone, neither of which
matches. So half of a mix is weighed at each decision. `read-N` is N forbids
that are all weighed.

"One at a time" is one client doing a lifecycle over and over. A trial run
showed those times drift up as a board fills, and with the background load,
by more than a policy costs. So each arm takes turns, lifecycle by lifecycle,
with the same steps on a channel no policy covers. "Over none" is the
difference of the two medians in a run. The fixed rates are 100 a second and
400, the last rate below saturation in the comparison with `main` (the draft
said 800, which today neither build sustains).

| # | Hypothesis | Pass |
| --- | --- | --- |
| P1 | Up to 100 mixed policies cost little | median claim, one at a time, at most 1 ms over none; at 100 a second p99 within 5 ms of none; at 400 a second at least 90% of the completions with none |
| P2 | 1,000 mixed are felt but work | at 100 a second p99 under 1 s and all completed; median claim at most 5 ms over none |
| P3 | Cost follows the policies weighed, not those written | the claim's added time with `read-100` is above that with `mix-100` |
| P4 | Depth is free | median claim at 8 segments at most 0.3 ms over 1 segment, with 0 and with 100 policies |
| P5 | `POST /can` for `take` is cheap | p50 under 2 ms at 1 and 10 weighed policies, p99 under 10 ms at 100 |

### Renewals

A 30 s lease, so each claim renews every 10 s: 10 and 100 renewals a second.

| # | Hypothesis | Pass |
| --- | --- | --- |
| R1 | 1,000 held claims are no load | p99 under 50 ms, none refused, server under 25% of one core |
| R2 | The gate's queries run in the renewal's own transaction | Postgres transactions a second within 5% of main's |
| R3 | They cost some CPU | server and Postgres CPU each at most 1.5 times main's at 1,000 |

### A `forbid` while agents work

200 claims held by ten agents, renewing every 10 s; 20 open tasks a second
offered by the real ranker. The board then forbids one agent. Time runs from
the write's answer.

| # | Hypothesis | Pass |
| --- | --- | --- |
| B1 | Its claims end at their next renewal | all 20 end, as `refused`, within a third of the lease plus 1 s: 11 s |
| B2 | Nothing new reaches it | 0 offers written to it and 0 claims by it after the answer; a task named for it is 403 |
| B3 | Nobody else is touched | 0 claims of the other nine end |

### An agent with its owner's rights

`user:ada` holds plain `read` and `post`; her agent holds nothing of its own.

| # | Hypothesis | Pass |
| --- | --- | --- |
| A1 | Finding the owner's grants costs under half a millisecond | p50 of a post and of a feed read within 0.5 ms of the person's, p99 within 3 ms |
| A2 | Reading 50 messages costs an agent the gate too | p50 within 1.5 ms of the person's |

### The whole path

A signed delivery to an inbound hook makes a task for one of four agents;
two `stafet runner` processes with four slots each run a scripted agent
(`bash`); `stafet helper` sends `task.completed`, signed, to a receiver that
checks it. 10, 50, 100 and 200 tasks a second for 20 s; one delivery in ten
is sent twice. (The first draft had 5, 10 and 20 a second and a line of 2 s;
a trial of the harness took 17 ms, so both were tightened before the first
counted run.)

| # | Hypothesis | Pass |
| --- | --- | --- |
| W1 | Work flows at up to 50 a second | post to completion p99 under 250 ms at 10 and 50, one copy and two; completions at least 90% of the rate. 100 and 200 are reported, not judged |
| W2 | Nothing is lost or done twice | 0 tasks lost, 0 run or completed twice, 0 webhooks missing or badly signed, one task per delivery |
| W3 | The webhook follows at once | from the completion to the receiver p99 under 250 ms at 10 and 50 |

## The background load

Two other programs ran the whole time and were not ours to stop: Docker's
virtual machine and LM Studio. Together they used 204% of a core at the
median, never under 186%, and over 426% in a tenth of 944 samples
(`results/background.tsv`). So about two to four of the eight cores were
taken.

- Absolute numbers are lower than an idle machine would give. `main` today
  finishes 530 ± 60 of 800 tasks a second, where docs/16 recorded 800 ± 0.
  **Do not compare this page with docs/16's older tables**; the comparison
  that counts is new against `main`, alternated.
- Tails are the noisiest. Where an interval is wider than the effect, the
  result below says "not shown".

## Results

Run on 22 December 2026. Mean ± 95% interval over runs; times in
milliseconds. `e19/summary.py` prints every table.

### Against `main`

One copy, post to claim and completions a second:

| Rate | Runs | main p50 | new p50 | main p99 | new p99 | main done/s | new done/s |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 10 | 3 | 7.4 ± 0.1 | 7.2 ± 0.3 | 12 ± 1 | 11 ± 4 | 10 | 10 |
| 50 | 3 | 3.2 ± 0.1 | 3.6 ± 0.1 | 8 ± 2 | 10 ± 1 | 50 | 50 |
| 100 | 5 | 3.1 ± 0.2 | 3.5 ± 0.1 | 12 ± 3 | 15 ± 6 | 100 | 100 |
| 200 | 3 | 8 ± 1 | 8 ± 2 | 208 ± 79 | 215 ± 29 | 200 | 200 |
| 400 | 3 | 56 ± 39 | 263 ± 115 | 956 ± 281 | 1,483 ± 733 | 398 ± 1 | 398 ± 4 |
| 500 | 3 | 114 ± 75 | 1,009 ± 743 | 1,525 ± 805 | 3,038 ± 440 | 484 ± 24 | 453 ± 16 |
| 600 | 3 | 705 ± 370 | 2,736 ± 808 | 2,279 ± 1,315 | 7,029 ± 1,579 | 559 ± 64 | 426 ± 42 |
| 800 | 5 | 2,878 ± 436 | 5,295 ± 478 | 7,789 ± 1,778 | 11,976 ± 1,058 | 530 ± 60 | 362 ± 33 |

500 and 600 were added after the first five rounds, which showed `main`
holding 400 and not 800. No sweep reached 1,600: it stops at saturation. By
L2's rule (90% of the rate, p99 at most 2 s) `main` saturates between 500
and 600, new between 400 and 500. New finishes 0.94 ± 0.07 of what `main`
does at 500, 0.76 ± 0.09 at 600 and 0.69 ± 0.07 at 800.

One request at a time, medians, 15 alternated rounds (10 of them added to
narrow the intervals):

| Step | main | new | difference |
| --- | --- | --- | --- |
| Make a task | 0.83 ± 0.07 | 1.25 ± 0.12 | +0.42 ± 0.15 |
| Claim | 1.13 ± 0.09 | 1.50 ± 0.15 | +0.37 ± 0.20 |
| Renew | 0.77 ± 0.06 | 1.24 ± 0.12 | +0.47 ± 0.15 |
| Complete | 0.98 ± 0.08 | 1.41 ± 0.15 | +0.43 ± 0.19 |
| Post | 0.53 ± 0.04 | 0.55 ± 0.06 | +0.01 ± 0.08 |

| # | Verdict |
| --- | --- |
| M1 | **Not shown.** p99 +3.0 ± 8.4 ms, so the estimate is over the 2 ms line and the interval holds both. The median is +0.38 ± 0.13 ms |
| M2 | Held: 94% at 500, the highest rate `main` sustained. Past it the gap widens to a third |
| M3 | Held: event delay p99 5.6 ± 0.6 against 6.4 ± 1.4 |
| M4 | **Failed for completing**, +0.43 where 0.3 was allowed; held for the rest. The hypothesis was wrong: completing asks no policy, but [signing in](#where-the-time-goes) costs every agent request |

### Policies

One at a time, median over none, 5 runs:

| Policies | Weighed | Claim | Renew | Make a task | Completions at 400/s, against none |
| --- | --- | --- | --- | --- | --- |
| 10 mixed | 4 | +0.03 ± 0.03 | +0.03 ± 0.02 | +0.03 ± 0.02 | 1.01 ± 0.06 |
| 100 mixed | 50 | +0.17 ± 0.02 | +0.18 ± 0.08 | +0.18 ± 0.02 | 0.98 ± 0.07 |
| 100, all weighed | 100 | +0.30 ± 0.07 | +0.31 ± 0.05 | +0.33 ± 0.09 | 0.96 ± 0.10 |
| 1,000 mixed | 500 | +1.35 ± 0.04 | +1.33 ± 0.05 | +1.43 ± 0.05 | 0.59 ± 0.07 |
| 1,000, all weighed | 1,000 | +2.25 ± 0.06 | +2.27 ± 0.06 | +2.34 ± 0.02 | 0.38 ± 0.02 |

About 2 to 4 µs for each policy weighed. Completing and posting did not
change. At 100 a second every arm kept up (99.7 a second or more); the worst
mean p99 was 189 ± 111 ms, with 1,000 all weighed.

Depth, one at a time, claim over the reference two segments down:

| Segments | No policies | 100 on the path, 50 weighed |
| --- | --- | --- |
| 1 | −0.01 ± 0.03 | +0.15 ± 0.01 |
| 4 | +0.01 ± 0.02 | +0.18 ± 0.03 |
| 8 | +0.05 ± 0.01 | +0.21 ± 0.01 |

So under 0.01 ms a segment.

`POST /can` for `take`: p50 0.86 ± 0.42, 0.96 ± 0.46, 0.81 ± 0.19 and
1.13 ± 0.02 ms at 0, 1, 10 and 100 weighed policies; p99 at most
1.73 ± 1.03.

| # | Verdict |
| --- | --- |
| P1 | Held for the claim and for completions. **Not shown for p99 at 100 a second**: +1 ± 167 ms at 100 mixed and +13 ± 129 at 10, because p99 follows how much the board had already done ([below](#seen-on-the-way)), not the policies |
| P2 | Held: +1.35 ms; p99 143 ± 143 ms, all completed |
| P3 | Held: +0.30 with 100 weighed, +0.17 with 50 of 100 |
| P4 | Held: +0.06 ms from 1 to 8 segments, with and without policies |
| P5 | Held |

### Renewals

3 runs, 40 s each:

| Held | Build | p50 | p99 | Server CPU | Postgres CPU | Transactions/s |
| --- | --- | --- | --- | --- | --- | --- |
| 100 | main | 4.5 ± 0.1 | 7.0 ± 1.9 | 1.9 ± 0.1% | 2.4 ± 0.0% | 61 ± 1 |
| 100 | new | 6.0 ± 0.1 | 8.8 ± 1.7 | 2.4 ± 0.1% | 3.4 ± 0.1% | 81 ± 1 |
| 1,000 | main | 3.1 ± 0.8 | 7.5 ± 1.3 | 11.1 ± 0.7% | 16.5 ± 1.6% | 510 ± 1 |
| 1,000 | new | 3.7 ± 0.7 | 7.3 ± 0.9 | 13.3 ± 1.7% | 21.0 ± 3.3% | 711 ± 14 |

No renewal was refused. With the default lease of 300 s the rates, and so
the cost, are a tenth of these.

| # | Verdict |
| --- | --- |
| R1 | Held |
| R2 | **Failed**: 39% more transactions, two more a renewal. The gate's queries are inside the renewal's transaction, as designed; the two are the sign-in's |
| R3 | Held: 1.2 times the server CPU and 1.3 times Postgres's |

### A `forbid` while agents work

5 runs. The write took 2.4 to 6.0 ms. In every run all 20 claims ended as
`refused`, the last after 9.86 ± 0.15 s (worst 9.96), which is the renewal
interval: the claims renewed evenly over 10 s, so the last to ask is the last
to end. No offer and no claim went to the agent after the answer, while the
others got 3,600 offers and 404 claims a run; before it, it had made 91 to
104 claims. A task named for it was 403. No other agent's claim ended.

B1, B2 and B3 held. With the default lease the same wait is up to 100 s.

### An agent with its owner's rights

5 runs of 1,000 requests each, in turn:

| Request | Person p50, p99 | Agent p50, p99 | Difference p50, p99 |
| --- | --- | --- | --- |
| Post | 0.87 ± 0.00, 1.59 ± 0.09 | 0.99 ± 0.02, 1.77 ± 0.10 | +0.12 ± 0.01, +0.18 ± 0.17 |
| Feed of 20 items | 2.26 ± 0.03, 4.15 ± 0.13 | 2.28 ± 0.01, 4.16 ± 0.09 | +0.02 ± 0.02, +0.01 ± 0.13 |
| Read 50 messages | 0.81 ± 0.01, 1.53 ± 0.07 | 1.32 ± 0.00, 2.60 ± 0.20 | +0.51 ± 0.00, +1.07 ± 0.13 |

A1 and A2 held. The person here is the agent's owner, and the server looks
the owner up for them too when they read the feed, which hides that cost in
the feed row.

### The whole path

3 runs; times from the task's creation to its completion, and from there to
the receiver:

| Copies | Rate | Done/s | To done p50 | To done p99 | Webhook p50 | Webhook p99 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 10 | 10 | 17 ± 1 | 29 ± 7 | 1.6 ± 0.1 | 3 ± 1 |
| 1 | 50 | 50 | 14 ± 3 | 70 ± 141 | 1.4 ± 0.2 | 6 ± 6 |
| 1 | 100 | 97 ± 6 | 348 ± 317 | 945 ± 75 | 3.0 ± 0.4 | 26 ± 16 |
| 1 | 200 | 88 ± 4 | 11,862 ± 492 | 19,285 ± 4,299 | 4.1 ± 0.7 | 30 ± 13 |
| 2 | 10 | 10 | 17 ± 0 | 26 ± 3 | 1.4 ± 0.1 | 3 ± 1 |
| 2 | 50 | 50 | 13 ± 1 | 82 ± 182 | 1.4 ± 0.1 | 69 ± 259 |
| 2 | 100 | 99 ± 4 | 326 ± 305 | 1,245 ± 350 | 4.1 ± 2.7 | 128 ± 218 |
| 2 | 200 | 84 ± 4 | 13,149 ± 439 | 20,753 ± 1,082 | 5.7 ± 0.4 | 43 ± 21 |

Two runners with four slots each finish about 100 tasks a second on this
machine, and a second copy does not help: each task also starts a shell.
Which of the slots, the shells and the cores is the limit was not separated.

43,224 deliveries, and a tenth of them again, made 43,224 tasks. Each ran
once by the agents' own ledger, completed once, and reached the receiver
once, rightly signed.

W1, W2 and W3 held. For W1 and W3 the intervals at 50 a second are wide, but
each run was under its line: the worst were 167 ms and 189 ms.

### L3 to L6 and the faults

These are in [docs/16](../../../docs/16_testing.md#after-the-rework). In
short: L3 still fails on transactions, more so (675 a second against
`main`'s 509); L4 and L5 pass; L6 fails on both builds alike; F1 to F8 pass
on all five seeds.

## Where the time goes

Found by reading, and matching what was counted. Nothing was changed.

- **Every request by an agent signs in with two more reads**, each a
  transaction of its own: its owner, then the owner's teams and grants
  (`stafet-kernel/src/auth.rs:160` and `:165`). This is the two transactions
  a renewal gained, and why completing a task got slower. One query with the
  token's would do.
- **The bundle cache saves the parse, not the read.** Each decision fetches
  the source text of every policy weighed (`scoped`,
  `stafet-server/src/policies/store.rs:485`), copies it
  (`policies/gate.rs:269`), and then looks the set up by ID and version only
  (`policies/cache.rs:64`). The crate's own cost grows by about 0.2 µs a
  policy (41 to 63 µs over 100); the server's by 2 to 4 µs. Reading IDs and
  versions first, and sources only on a miss, should remove most of the
  difference. That is untested.
- **Past saturation** both together are likely why the new build falls
  further, as each lifecycle asks Postgres more on a machine with no core to
  spare. This was not separated by experiment.

## Seen on the way

- **Claims slow down as a board is used, on both builds.** At 100 a second
  `main`'s p99 went from 12 ± 3 to 34 ± 25 ms after one spell at 400 a
  second, and its median from 3.0 to 5.0; the new build's from 13 ± 4 to 33
  and 80 ms in the two runs that got that far. The cause was not looked for.
- The first policies run was thrown away: a saturated arm left tasks for the
  next one. The harness now drains the queue between arms.

## Not shown

- An idle machine, separate machines, Linux, a real network.
- What the ceiling is without the background load, and whether the gap past
  saturation is the same there.
- `main` on the policy boards, the whole path, streams, overload and two
  copies: those ran on the new build only.
- Policies with long conditions or near the 16 KiB limit; many different
  sets at once, which could outgrow the cache of 2,048; many teams an owner.
- The wake-up of every waiting claim when a policy is written, with
  thousands waiting.
- L3 at 1,000 claims and both stream rows are one run each.
- Runs over a few minutes. The `controls` builds were not repeated.
