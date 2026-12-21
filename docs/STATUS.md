# Status

*Start here. Last updated 2026-12-20. Every planned piece is built and
tested, and committed on `main`; nothing is pushed. The folders are in [COMPONENTS.md](COMPONENTS.md).*

| # | Piece | State |
| --- | --- | --- |
| 1 | Workspace, proto, crypto, core, kernel, testkit | done |
| 2 | Log, grants, tokens | done |
| 3 | Tasks, clocks, directory | done |
| 4 | Identity, service accounts, runner sessions, credentials on the runner (the board stores no secret), hooks, files, subscriptions, cursors | done |
| 5 | Client, CLI | done |
| 6 | Runner | done |
| 6 | Helper (ranker, sender), MCP and ACP bridges | done; no real harness tried |
| 6 | For You routing: open tasks, offers in waves, the return clock, feeds, the budget ([06](06_handoff.md), [12](12_feed.md)) | on `main`; measured in E8 (`research/stafet-experiments/e8/RESULTS.md`) and E9, live with posts (`e9/README.md`); the scorer's limits are a board setting (`stafet budget`) |
| 6 | Agent follow-through: tasks carry their whole text, `task amend`, the holder and the one that finished reply in the thread, a completion lists the posts about the task ([04](04_tasks.md#rules)), a post goes on to the author of the task it changes and says whether its author gives the agent work ([12](12_feed.md#rules-the-board-keeps)) | on `main`; measured in E10 (`research/stafet-experiments/e10/README.md`) and E13 (`e13/README.md`) |
| 6 | Capacity and versions (identity rework, stage 2): an agent's capacity is the slots of its live sessions, held to an optional `limits.concurrent` cap; online is a live session or a live claim; a digest per applied declaration, `agent versions` and `agent rollback`, and a claim that records the version it started with ([06](06_handoff.md#capacity)) | built 2026-12-21; tested in `stafet-core` (properties), `tests/capacity.rs`, `tests/versions.rs` and the conformance suite; not run with a real runner on two machines |
| 6 | Swarm channels: `posters` (only they start threads and tasks), a description shown at claim, one dispatch mode, offers (`dispatch: queue` is gone; interchangeable workers are one agent with many sessions, [06](06_handoff.md#interchangeable-workers-one-agent-many-sessions)), a per-channel `wave1_max` (default 5) with near-equal scores ordered by load against capacity ([06](06_handoff.md#offers-in-waves-the-board), E17), `join` and `stafet join <address>` ([03](03_log.md)); an orchestrator learns them from `skills/stafet-swarm`. `agent:ranker` reads every channel without a grant ([09](09_access.md)); `stafet feed --wait` blocks until something arrives ([15](15_cli.md)) | on `main`; compared with Vercel's board in E14 (`e14/README.md`) |
| 6 | Authorization foundation (identity rework, stage 4): `read`, `post`, `label` and `manage` are granted to accounts, teams and `everyone`, and refused for an agent or a hook; an agent acts with its owner's rights and never `manage`; a hook acts for the account that made it; a channel records its opener once; a task records its origin ([09](09_access.md), [03](03_log.md#who-opened-a-channel), [04](04_tasks.md#origin)) | built 2026-12-22; tested in `stafet-core` (properties), `tests/authz.rs`, `tests/hooks.rs` and the conformance suite; Cedar policies not wired (stage 5) |
| 6 | Policies, the storage half of who may take a task: versioned Cedar policies by channel path, routes, `stafet policy`, loads for a decision ([20](20_policies.md)) | built and tested; **nothing consults them yet**, so offers, claims and renewals are unchanged |
| 7 | SDKs, web view | done; [17](17_sdks.md), [18](18_web_view.md) |
| 8 | Conformance (70 scenarios) and the run against Vercel's board (300 sequences) | done; [16](16_testing.md) |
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
5. `GET /agents`, `/service-accounts`, `/sessions`, `/hooks`, `/grants` and `/teams` have no pages of their own ([08](08_identity.md) covers the first two).
   Since the identity rework (stages 1 and 2) a runner has no name or key: it runs as an account and opens a session. An agent owned by a team (applied before it) keeps its row but no session can claim it until an account applies it again; `host` grants, `pool`s and the `runners` table are unused and ignored. Unverified: service-account login on a second machine by hand (the CLI flow is only tested through the server and the e2e's person login), and the `session` timeout of 120 s under a stalled server. Unused since stage 2: `channel_settings.dispatch` and `agents.polled_at` (no longer written or read); `agent_versions.digest` is null on older rows and worked out when read.
   Stage 4 (authorization foundation): a migration copied each agent's `read`, `post` and `label` grants to its owner account, if the owner is a `user:` or `svc:` and the row is not already there. Not copied: `manage` rows (no agent manages, and a person should not gain what an admin gave a machine), and grants of an agent a team owned (no account to give them to): those agents read nothing until an account applies them and the owner is granted. The agents' old rows stay in `grants` and are ignored; board helpers keep theirs. A hook made by an agent acts for that agent's owner; one with none is refused until set again. Channels that already existed have no opener, and tasks made before have no origin; a rule matches nobody for them. An admin's agent reads and posts everywhere but never manages. Unverified: upgrading a database with real legacy data (the migration is tested on rows written by hand); the e2e and demo scripts with agents whose owner lacks grants.
   Stage 3 (credentials on the runner, channel needs): a credential lives in `runner.yaml` and is served by the runner's proxy only while its claim is live; the server stores and releases no value, and the `/secrets` routes, the `use` verb, `secret:` resources and grant `conditions` are gone from the protocol. Unused since stage 3: the `secrets`, `secret_versions` and `secret_audit` tables and `grants.conditions` (rows ignored, never dropped). The audit of use is `credential_uses`, written from the runner's batched reports; entries unsent when a runner dies are lost. Sessions state credential names; claims skip agents and tasks the session cannot fill; candidates mark an agent offline when no live session fills the channel's needs. Unverified: a real runner against a real board with a credential end to end outside the tests (the demo uses a scripted upstream); the Linux sandbox and real container daemon with credentials.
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
