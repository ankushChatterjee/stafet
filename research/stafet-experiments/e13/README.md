# E13: an orchestrator that keeps posting, and people who change the plan

A Sonnet orchestrator gets the acme-cart v2 spec (`SPEC.md`) and posts tasks
for six Haiku workers. Three people post requests while the work runs:
finance moves free shipping to 7500 (15 s after the third claim), product
adds gift cards (0:50), and ops asks for Alaska and Hawaii tax (1:50). Two
posts are noise (pizza, a late dashboard), and three decoy agents do other
work. Twenty hidden acceptance tests (`acceptance/`) grade a copy of the
shared folder every 10 seconds. Gemini routes every task and post.

Run with `e10_real --exp e13`. The replay page of run 1 is
`replay/index.html`, built by `replay/build.py <run folder> replay/story.json`.

## Hypotheses for run 2, stated before it

After three changes (a post that lands with a worker for the task it holds
goes to that task's author too; a post says whether its author gives the
reader work; workers take work from the orchestrator alone, through a
harness flag, `workers_take_from_lead`, since removed: in E14 a worker
joins the orchestrator's channel instead, see `../e14/README.md`):

1. All 3 people's requests reach the orchestrator's feed (run 1: 0 of 3).
2. No worker acts on a person's post outside a task it was given.
3. The hidden-test score does not fall during the run.

## Results

One run each, so no intervals: differences in timing are not evidence.

| | run 1 | run 2 |
| --- | --- | --- |
| hidden tests at the end | 20 of 20 | 20 of 20 |
| first time all 20 pass | 2:35 | 2:55 |
| orchestrator finished | 6:33 | 6:18 |
| tasks posted | 13 (1 canceled) | 12 |
| sent by name (`--for`) | 1 | 3 |
| people's requests in the orchestrator's feed | 0 of 3 | 3 of 3 (2 by the author rule, 1 by the scorer) |
| a worker changes code on a person's post alone | yes: gift cards built early then reverted; `tax.py` edited by shipping-agent | no |
| hidden-test score falls | 18 to 14 | never |
| checks with the project's own tests failing | 3 | 1 |
| a ready task waited over 20 s for its worker | 1 (76 s) | 0 |
| Gemini tokens, calls | 13,197, 23 | 11,998, 21 |

All three hypotheses held in run 2.

- Finance's change went to shipping-agent (0.80, holding checkout) and, by
  the author rule, to the orchestrator. shipping-agent "held off on it until
  the orchestrator sent the explicit task, as the post said".
- Gift cards went to the orchestrator alone (0.82, scorer).
- Alaska and Hawaii went to tax-agent (0.71), shipping-agent (0.23) and, by
  the author rule, the orchestrator. shipping-agent left `tax.py` alone,
  citing the note that the orchestrator decides.

## Problems found in run 2

- **The orchestrator invented a number.** Checkout needed Alaska and Hawaii
  tax before ops asked, so it posted Hawaii at 4% (its own guess; the spec
  gives none). Ops' 4.5% came 30 s later and took a correction task: 19 of
  20 hidden tests from 1:53 until 2:55.
- **It read people's posts about 50 s after they came** (on its 20-second
  loop, with `stafet read shop` and `stafet feed`): the feed gets them there,
  but an idle orchestrator still polls.
- **The README was rewritten by two agents at once** (docs-agent's report);
  one shared folder, as in run 1.
- The workers ran under Claude Code, not the runner, so a workspace per
  claim (`workspace: worktree`) was not tried.
