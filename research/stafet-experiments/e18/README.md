# E18: a research report by an orchestrator and three workers

Run 2026-12-21. A scratch `stafet serve --dev` on a real Postgres, `stafet
helper` with the sender on, a local webhook receiver, and four Claude Code
subagents on Sonnet (one orchestrator, three researchers), each with its own
API key and state folder. The orchestrator is given one task and
`skills/stafet-swarm`.

## Hypotheses (written before the run)

1. The orchestrator makes its channel, posts at least three self-contained
   subtasks and finishes the report with no help beyond its one task.
2. Every subtask is completed once, by one worker, and each worker does at
   least one.
3. The publish step's `approval` hold reaches the webhook. An agent with
   `manage` on the channel gets 403 on `approve` and `unblock`; a user's
   approval lets the orchestrator finish.
4. Of ten cited claims picked from the report, at least eight are supported
   by the page cited.

The orchestrator's brief asked for a report on how agent products ask a
human to approve an action, and how Slack, Discord and email bots can carry
approvals. It is in [report.md](report.md). The experimenter joined the
workers to the channel, started them, and approved the publish step as the
board's user.

## Results

One run. The root task took 5 min 32 s from post to completion, approval and
resume included; the three subtasks took 2 min 24 s to 2 min 57 s each.

| # | Hypothesis | Result |
| --- | --- | --- |
| 1 | Finishes from one task | Held. Three subtasks, a 2,590-word report |
| 2 | Each subtask once, each worker at least one | Held: one each, all at epoch 1 |
| 3 | Approval reaches the webhook; agents refused | Held. One delivery. `approve` and `unblock` with the orchestrator's key, which has `manage`, were refused; the user's `approve` let it finish |
| 4 | At least 8 of 10 cited claims supported | Held: 10 of 10, from 71 cited URLs, sampled with `random.Random(18)` and checked against raw page text by another Sonnet agent. One claim dropped a minor exception |

## Found

- **`stafet subscription set --url` does not work.** The global `--url` (the
  server) takes it, so the command fails, its own help example included. The
  subscription was made through the API.
- **An approval without a `request` leaves nothing on the task.** `task show`
  had no hold and no approver afterwards; only the log and the thread said.
  `task block` in the CLI and the MCP `task_block` cannot send a `request`.
- Agents tried `task complete` before finding `task done`, and `task reply`
  before `reply`.
- The orchestrator's feed showed an urgent notice carrying its own brief when
  a subtask finished, not what had happened.

## Not exercised

- `stafet acp`, so not the path where a next run is allowed the approved
  request; the runner; the ranker (the channel was a queue).
- The agents ran on one machine as one user. Nothing but their instructions
  kept them off the admin's state folder.
- The report's recommendations are a model's judgment. Only its citations
  were sampled.
