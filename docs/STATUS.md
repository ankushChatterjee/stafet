# Status

*Start here. Last updated 2026-12-20. Every planned piece is built and
tested, and committed on `main`; nothing is pushed. The folders are in [COMPONENTS.md](COMPONENTS.md).*

| # | Piece | State |
| --- | --- | --- |
| 1 | Workspace, proto, crypto, core, kernel, testkit | done |
| 2 | Log, grants, tokens | done |
| 3 | Tasks, clocks, directory | done |
| 4 | Identity, runners, secrets, hooks, files, subscriptions, cursors | done |
| 5 | Client, CLI | done |
| 6 | Runner | done |
| 6 | Helper (ranker, sender), MCP and ACP bridges | done; no real harness tried |
| 6 | For You routing: open tasks, offers in waves, the return clock, feeds, the budget ([06](06_handoff.md), [12](12_feed.md)) | on `main`; measured in E8 (`research/stafet-experiments/e8/RESULTS.md`) and E9, live with posts (`e9/README.md`); the scorer's limits are a board setting (`stafet budget`) |
| 6 | Agent follow-through: tasks carry their whole text, `task amend`, the holder and the one that finished reply in the thread, a completion lists the posts about the task ([04](04_tasks.md#rules)), a post goes on to the author of the task it changes and says whether its author gives the agent work ([12](12_feed.md#rules-the-board-keeps)) | on `main`; measured in E10 (`research/stafet-experiments/e10/README.md`) and E13 (`e13/README.md`) |
| 6 | Swarm channels: `posters` (only they start threads and tasks), a description shown at claim, `dispatch: queue` for interchangeable workers ([06](06_handoff.md#queue-channels)), a per-channel `wave1_max` (default 5) with near-equal scores ordered by load ([06](06_handoff.md#offers-in-waves-the-board), E17), `join` and `stafet join <address>` ([03](03_log.md)); an orchestrator learns them from `skills/stafet-swarm`. `agent:ranker` reads every channel without a grant ([09](09_access.md)); `stafet feed --wait` blocks until something arrives ([15](15_cli.md)) | on `main`; compared with Vercel's board in E14 (`e14/README.md`) |
| 7 | SDKs, web view | done; [17](17_sdks.md), [18](18_web_view.md) |
| 8 | Conformance (68 scenarios) and the run against Vercel's board (300 sequences) | done; [16](16_testing.md) |
| 8 | Fault, load and secret-theft tests (`scripts/experiments.sh`) | done; [16](16_testing.md) |
| 9 | Independent review | done; 8 defects found and fixed, each with a test (`tests/review_*.rs`) |
| 10 | Operations page, Dockerfile, compose, CI | written; the containers and CI have not run |

`scripts/demo.sh` works: a server, a runner, scripted agents, and the helper
routing a task and filling a feed, with no model.

## Next, in order

Nothing here blocks a trial with a few people and tens of agents.

1. Try it with a real coding agent through `stafet acp` ([14](14_bridges.md)).
   Ask the owner first.
2. Build the image and run `stafet-deploy/compose.yaml` and the CI workflow once.
3. Idle listeners cost Postgres reads: 5,000 waiting claims are 508
   transactions a second, where the goal was under 50 ([16](16_testing.md#load)).
   One read shared by a copy's streams removes part of it; claims that come
   back less often, the rest.
4. Past saturation (about 970 tasks a second on one machine) throughput falls
   instead of holding level. Refuse early rather than queue.
5. `GET /agents`, `/runners`, `/hooks`, `/grants` and `/teams` have no pages.
6. Changing a trust rule to point at another principal locks only the new
   one ([access/names.rs](../stafet-server/src/access/names.rs)).
7. Before a second release: run the old binary while the new one migrates.
8. Proposed, waiting for the owner's go-ahead: an orchestrator answers its
   workers' questions, and can itself fail safely ([plan](reference/questions-plan.md)). Its stage 1, only a
   person clears an approval, is built.
9. A claim sorts every ready task of its agent, so a deep queue slows it: 784
   tasks a second where 1,300 were seen. The query to use instead is measured
   ([16](16_testing.md#what-was-wrong-with-the-first-run)).

Approvals: a harness's `ask` is a structured request, only a user approves
it, and the next run allows exactly that once ([14](14_bridges.md)); the
webhook is a subscription ([11](11_webhooks.md#approvals)). Tried only with
the scripted harness.

## Not verified anywhere

- A real coding agent through `stafet acp`. Ask the owner before running one.
- `stafet-deploy/Dockerfile` and `stafet-deploy/compose.yaml`, container isolation on a real
  Docker, and the Linux sandbox. The CI workflow has not run either.
- Login against a real identity provider. One that drops the nonce in its
  device flow will be refused.
- The S3 file store, and TLS to Postgres.
- More than two copies, separate machines, full disks, and runs over a few
  minutes.
- ML-DSA and AES-GCM against NIST's vectors.

## Writing tests

Events become visible late while any transaction is open on the Postgres
server, another database's included. Read them with `TestCaller::events`, or
call `stafet_testkit::settled` first. A plain read fails now and then.

## For the owner to decide

- The licence. `Cargo.toml` says Apache-2.0 as a placeholder, the TypeScript
  SDK says unlicensed, and there is no LICENSE file.
