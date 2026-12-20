# E8: For You routing, results

> [!NOTE]
> These runs predate two changes E9 made: a later wave opens by the
> return clock, never past a busy offered agent, and posts are scored by
> one choice question. The Gemini arms have not been run since; see
> [../e9/README.md](../e9/README.md).

Run 2026-12-19 on one Mac (Apple silicon), against the hypotheses in
[HYPOTHESES.md](HYPOTHESES.md), written before the first run. Each run
started its own Postgres and `stafet serve` and `stafet helper` processes
from branch `for-you`. Ranges are min to max over seeds.

```bash
cargo run -p stafet-experiments --bin e8_route -- --scorer gemini --spread 900 --seed 1
cargo run -p stafet-experiments --bin e8_route -- --scorer gemini --spread 60 --seed 1
cargo run -p stafet-experiments --bin e8_route -- --scorer rules --spread 60 --seed 1
# B, in the Vercel board checkout's prototypes/handoff/bench:
node run.mjs --design B --workload W1 --seed 1 --port 4950 --directory ../dataset/directory.json --truth ../_truth/truth.json --out results-e8/B-W1-1.json
```

## Outcomes (150 tasks: 125 with an owner, 25 for a person)

| Arm | Seeds | Valid | Person, returned | Wrong | Stuck | Owner's claim after post, median (p90) | Claims a task |
| --- | --- | --- | --- | --- | --- | --- | --- |
| **G-paced** (Gemini, 900 s) | 2 | 122–123 | 25 | 2–3 | 0 | 0.6 s (1.1–1.2 s) | 2.8–3.6 |
| **G-burst** (Gemini, 60 s) | 3 | 122–123 | 25 | 2–3 | 0 | 12–17 s (28–35 s) | 14.0–16.8 |
| **R** (rules, 60 s) | 3 | 122 | 25 | 3 | 0 | 13–35 s (26–68 s) | 19.5–20.3 |
| **B** (Vercel board, W1) | 3 | 23–26 | 0 right (8–11 claimed by a person) | 0 | 116 | 0.3–0.4 s | under 1 |

- **Valid**: completed by an owner. **Wrong**: completed by an agent that
  is not an owner. **Stuck**: neither completed nor back with a person
  when the run ended.
- **Wrong** is the same few tasks in every Stafet arm, rules included
  (HU026 to HU029, AL004, AL041). In the recorded decisions a second
  agent accepts each of them, and it claimed before the owner. That comes
  from the dataset, not the order.
- B's 116 stuck tasks are its design: a task with no label match waits
  for a person who never comes. Its valid tasks are fast because only
  exact label matches move.

## The ranker

| Arm | Scored, ruled | Top choice an owner (scored) | Owner in a wave 1 of 3 or fewer | Wave 1 size, median | `other` ≥ 0.6: person, owned |
| --- | --- | --- | --- | --- | --- |
| G-paced | 145–150, 0–5 | 117/121, 121/125 (97%) | 121/121, 125/125 | 1 | 17/24, 18/25; 0 |
| G-burst | 40–43, 107–110 | 30–33 of 32–34 | 32–34 scored + 19–22 ruled | 40 | 5–8 of 8–9; 0 |
| R | 0, 149–150 | n/a | 26–27/125 | 39–40 | n/a |

The 5 decisions ranked by rules in G-paced seed 2 came from 5 calls that
failed in transit ("error sending request", one at the 10 s timeout). The
ranker does not retry a call.

## Hypotheses

| # | Verdict | Evidence |
| --- | --- | --- |
| H1 scorer quality | **holds** | Top choice an owner 97% (needed 80%); owner in wave 1 100% (needed 90%) |
| H2 rules | **fails in substance** | An owner is in wave 1 for 118–125 of 125, but wave 1 is everyone (median 40) because only a `wants` match scores. In a wave 1 of 3 or fewer: 21–22% |
| H3 `other` | **holds** | Person tasks: 70–72% at ≥ 0.6 (needed half); owned: 0% (allowed 5%) |
| H4 end to end | **holds** | Valid 122–123 (needed 110), 0 stuck, 2–3 wrong (allowed 5) |
| H5 against B | **holds** | +96 to +100 valid in both Gemini arms (needed +50) |
| H6 cost | **holds** | 1,941–1,950 input tokens per scored task (allowed 6,000) |
| H7 burst | **failed, then held after a fix** | See below |

### H7: what failed and the fix

The first three G-burst runs left 45, 58 and 48 tasks open at the end.
The ranker waited up to 10 s for budget per task. Its follower handles a
batch of events as a whole, so each wait held every task behind it:
decisions came up to 110 s after a task was posted, past the run. Letting
one task per lane wait (second run) did not help; skipping revisions that
already had offers (third run) did not either. The fix: the ranker never
waits, and what the bucket cannot cover now, rules rank. After it, G-burst
had 0 stuck in 3 of 3 seeds. Those are the G-burst rows above.

The cost of the fix is visible: in a burst about 70% of tasks are ranked
by rules, so wave 1 is everyone and agents claim and pass about 15 times
a task before its owner gets it.

## Gemini tokens

| Runs | Input tokens |
| --- | --- |
| G-paced, 2 seeds | 574,910 |
| G-burst, 3 seeds after the fix | 241,371 |
| G-burst, 3 runs before the fix | 370,265 |
| One key check | under 20 |
| **Total** | **about 1.19 million** |

The bucket held each run under 45,000 tokens a minute.

## What is not verified

- **The clocks are short** (a wave every 5 s, a return 10 s after the
  last wave) and the agents act on recorded decisions after 500 ms. Real
  agents take minutes, so the time per task here does not carry over.
- **Few seeds.** G-paced has 2, the others 3. The ranges are spreads,
  not intervals.
- **Gemini's answers can vary between calls.** Each task was scored once
  per run.
- **Post routing and the For You feed are not benchmarked.** E8 posts
  only tasks. Feed items were tested by hand (`scripts/demo.sh`) and in
  the server tests, not measured.
- **The E2 fault run** (`e2_faults`) was moved to the ranker and builds,
  but has not been run since.
- **B** ran on `vb serve` on the same machine, as in E7, with its own
  shortened wait (the last arrival plus 45 s).
