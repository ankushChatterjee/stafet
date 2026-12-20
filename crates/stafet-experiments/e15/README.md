# E15: swarms, measured by parallelism and briefs

E14 measured routing: whether a change, a CI failure or a question reached
the right agent. E15 measures what a swarm is for: one orchestrator splits a
problem into pieces, and workers build them at the same time. What matters
is how much of the work runs in parallel, how good the orchestrator's briefs
are, and what breaks when several workers share one tree. Stafet is neutral:
any harness's orchestrator posts through the CLI. So E15 also asks what a
harness's own swarm (here Claude Code's subagents) gains or loses on top of
Stafet.

## The problem

`gridcalc`, a small spreadsheet engine (`SPEC.md`), with a hidden test suite
grouped by area (`acceptance/`), graded every 10 s by `grade.py`. Its shape
is chosen for a swarm (`DAG.md`): a chain of 6 of its 17 pieces (refs,
lexer, parser, sheet, csvio, cli) that bounds the time, 10 pieces ready at
the start (more than 8 workers can take), seven function modules that can
all run at once, one registry file every function module must edit, and interfaces
(AST nodes, the calling convention) that a brief has to spell out. The
reference solution (`reference/`) passes all 121 hidden tests; the
starter none.

## Conditions

The same Sonnet orchestrator prompt and SPEC, Haiku workers, at most 8
workers at once, one shared working tree, no manager changes.

| | spawns workers | hands out work | workers ask questions | orchestrator learns of progress |
|---|---|---|---|---|
| **N, native** | Claude Code subagents (Agent tool) | in each subagent's prompt | no: a subagent runs to its end | when a subagent returns |
| **S, Stafet pool** | 8 workers already running, joined to its swarm channel | tasks with `--needs`; a free worker claims the next ready one | in the task's thread | `stafet feed --wait` |
| **H, native + Stafet** | Claude Code subagents | a Stafet task per piece; the subagent claims it by `--id` | in the task's thread | subagent returns, and `stafet feed --wait` |

H is the compatibility case: a harness's own swarm, using Stafet as the
shared record, with no change to either.

## Measures

From the grades (every 10 s), the board's events (S, H) and the
orchestrator's transcript (N, H: each subagent's start and return):

- **Progress:** hidden tests passed over time; time to 50%, 90% and 100%;
  final score.
- **Parallelism:** a worker is busy from its start (claim, or spawn) to its
  end (completion, or return). Concurrency(t) is how many are busy.
  - overlap: share of the run with at least 2 busy (paper B's measure),
  - mean concurrency, and utilization (busy worker-seconds / 8 x makespan),
  - serial collapse: share of the run with at most 1 busy while the
    critical path is not done.
  - dispatch gap: from a piece's dependencies being done (their area tests
    pass) to a worker starting it.
- **Briefs:** first-pass completeness (the area's hidden tests passing at
  the first grade after its piece first ends); rework (a piece redone or
  reopened); questions asked; interface mismatches (an area passes alone
  but integration tests fail).
- **Shared-tree damage:** regressions, an area's passing count dropping
  between grades (a concurrent write or a coupling break).
- **Cost:** tokens, the orchestrator's and the workers'.

## Hypotheses, stated before the runs

1. **All three reach at least 90%** of the hidden tests.
2. **S keeps more workers busy than N:** mean concurrency at least 1.3x.
   Native subagents come in batches the orchestrator waits on (fork-join),
   so a fast worker idles until the slowest returns; a pull queue with
   `--needs` lets a freed worker take the next ready piece.
3. **S reaches 100% (or its final score) no later than N.**
4. **H's parallelism is N's, within 20%:** the spawn pattern is the
   harness's; Stafet adds a record, questions and answers, not width.
5. **Briefs are about as good everywhere:** first-pass completeness within
   15 points, since the same orchestrator writes them. Questions come only
   in S and H.
6. **Every condition has at least one regression:** nothing here stops two
   workers writing the same file (the registry).
7. **In S, open tasks wait on busy workers:** a task posted with no `--for`
   is offered to at most 3 workers in its first wave, and the board waits
   while an offered worker is busy (`docs/06_handoff.md`), so with 8
   identical workers some ready tasks wait while others idle. If the
   orchestrator names workers (`--for`), the same happens behind a busy
   one.

One run per condition, so these are observations; Haiku and Sonnet vary
from run to run. Unverified: other harnesses' swarms (Kimi, DeepSeek)
would need their paid APIs; H stands in for them, since any of them can run
the `stafet` CLI.

## Results

Partial: two valid runs, then three cut short by the machine sleeping.
Intervals are one run each, so nothing here is a mean.

| | N (native subagents) | S (Stafet pool, offers) |
|---|---|---|
| final | 121/121 | 121/121 |
| t50 / t90 / t100 | 119 / 238 / 271 s | 237 / 457 / 513 s |
| finished | 334 s | 552 s |
| pieces | 10 (bundled) | 19 tasks |
| workers used | 8 | 5 of 8 |
| mean / peak concurrency | 2.45 / 8 | 1.46 / 4 |
| overlap | 0.34 | 0.40 |
| utilization | 0.23 | 0.16 |
| regressions | 0 | 0 |
| questions | none | 0 |

Against the hypotheses:

1. Both at 121/121: held.
2. S's mean concurrency is 0.6× N's, not 1.3×: refuted.
3. S reached 100% 242 s after N: refuted.
4. H: not measured (below).
5. No questions in S: not supported.
6. No regressions in either: refuted.
7. Held, and it is why 2 and 3 failed. The workers are alike, so the
   scorer ranked them nearly equal (w1 0.18, w2 0.13, w4 0.12, the rest
   0.11 or less) and wave 1 of every task was w1, w2 and w4. E16
   (`e16_position`) found why those three: the scorer gives each option a
   fixed score from its key and card, whatever the order. With identical
   cards that score is only the model's liking for the label. `w1` scores
   0.158 first or last, and a..h, or words like `ember`, show the same:
   one label is favored by a fixed small margin, in every order, for every
   task. The board held
   each task while they were busy, so w5, w6 and w8 never claimed one, and
   eleven tasks posted at 143 s queued behind three workers.

N's own limit is a fork-join barrier: eight workers started at 74 s and
the orchestrator waited for the slowest (201 s) before starting the next
piece at 217 s.

**Fixes from these runs:**

- `dispatch: queue` on a channel ([06](../../../docs/06_handoff.md#queue-channels)):
  open tasks go to the first joined worker that claims, oldest first, with no
  offers. The swarm skill sets it, and in S3 the orchestrator did so from
  the skill alone.
- A held claim whose token the board no longer knows (the lease ran out)
  is reported as `stale_claim` with `stafet task claim --id`, not as
  "sign in again with `stafet login`". In S3, all eight workers read the
  old message as a credentials problem and stopped with their work done
  but not recorded.

**Not valid:**

- **H:** the machine slept from 22:36:49 to 22:51:50 UTC while the
  orchestrator was starting its workers. On wake the board expired all
  eight assigned tasks (120 s start deadline).
- **H2 and S3:** the machine slept from 00:04 to 00:21 UTC and again
  from 00:45 UTC (`pmset -g log`). S3's leases all expired at 00:44:51.
  H2's orchestrator spent over 40 minutes writing briefs and had posted
  no task when it was stopped.

Not run yet: S with `dispatch: queue` on a machine that stays awake, and H.
Kimi's and DeepSeek's swarms need their paid APIs, so whether they drive
Stafet through the CLI as Claude's subagents do is unverified.
