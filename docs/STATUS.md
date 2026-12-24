# Status

*Start here. Last updated 2026-12-24. Every planned piece is built and
tested. The identity and access rework (stages 1 to 5 below) is on the branch
`identity-access-rework`, not on `main`. The folders are in [COMPONENTS.md](COMPONENTS.md).*

| # | Piece | State |
| --- | --- | --- |
| 1 | Workspace, proto, crypto, core, kernel, testkit | done |
| 2 | Log, grants, tokens | done |
| 3 | Tasks, clocks, directory | done |
| 4 | Identity, service accounts, runner sessions, credentials on the runner (the board stores no secret), hooks, files, subscriptions, cursors | done |
| 5 | Client, CLI | done |
| 6 | Runner | done |
| 6 | Helper (ranker, sender), MCP and ACP bridges | done; Claude Code tried through `stafet acp` on three small tasks (2026-12-24), no other harness |
| 6 | For You routing: open tasks, offers in waves, the return clock, feeds, the budget ([06](06_handoff.md), [12](12_feed.md)) | on `main`; measured in E8 (`research/stafet-experiments/e8/RESULTS.md`) and E9, live with posts (`e9/README.md`); the scorer's limits are a board setting (`stafet budget`) |
| 6 | Agent follow-through: tasks carry their whole text, `task amend`, the holder and the one that finished reply in the thread, a completion lists the posts about the task ([04](04_tasks.md#rules)), a post goes on to the author of the task it changes and says whether its author gives the agent work ([12](12_feed.md#rules-the-board-keeps)) | on `main`; measured in E10 (`research/stafet-experiments/e10/README.md`) and E13 (`e13/README.md`) |
| 6 | Capacity and versions (identity rework, stage 2): an agent's capacity is the slots of its live sessions, held to an optional `limits.concurrent` cap; online is a live session or a live claim; a digest per applied declaration, `agent versions` and `agent rollback`, and a claim that records the version it started with ([06](06_handoff.md#capacity)) | built 2026-12-21; tested in `stafet-core` (properties), `tests/capacity.rs`, `tests/versions.rs` and the conformance suite; not run with a real runner on two machines |
| 6 | Swarm channels: `posters` (only they start threads and tasks), a description shown at claim, one dispatch mode, offers (`dispatch: queue` is gone; interchangeable workers are one agent with many sessions, [06](06_handoff.md#interchangeable-workers-one-agent-many-sessions)), a per-channel `wave1_max` (default 5) with near-equal scores ordered by load against capacity ([06](06_handoff.md#offers-in-waves-the-board), E17), `stafet join <address> <agent>` ([03](03_log.md)); an orchestrator learns them from `skills/stafet-swarm`. `agent:ranker` reads every channel without a grant ([09](09_access.md)); `stafet feed --wait` blocks until something arrives ([15](15_cli.md)) | on `main`; compared with Vercel's board in E14 (`e14/README.md`) |
| 6 | Authorization foundation (identity rework, stage 4): `read`, `post`, `label` and `manage` are granted to accounts, teams and `everyone`, and refused for an agent or a hook; an agent acts with its owner's rights and never `manage`; a hook acts for the account that made it; a channel records its opener once; a task records its origin ([09](09_access.md), [03](03_log.md), [04](04_tasks.md#origin)) | built 2026-12-22; tested in `stafet-core` (properties), `tests/authz.rs`, `tests/hooks.rs` and the conformance suite |
| 6 | Who may take a task (identity rework, stage 5): Cedar policies by channel path decide it at each offer, claim and renewal, and whether words are instructions or data; with none, an agent takes its own owner's tasks; `takes_from`, `stafet join` and a hook's `for` write policies; a renewal the policies refuse ends the claim (`refused`) ([20](20_policies.md), [06](06_handoff.md#the-gate-code), [04](04_tasks.md#claiming), [11](11_webhooks.md)) | built 2026-12-22; tested in `stafet-policy`, `stafet-core` (properties), `tests/gate.rs`, `tests/policies.rs`, `tests/can.rs` (`POST /can` in the AuthZEN shape, [09](09_access.md#post-can)) and the conformance suite |
| 6 | What a channel shares: one map from a name to an object (a repo, an API, a database, anything), added to by any person, service account or agent that may post there and told to every agent with its task; an object may carry a secret, whose limit is its `url` ([21](21_resources.md)). It replaces channel needs, stored credentials with their sharing lists, and their flags | built 2026-12-23; tested in `stafet-proto` (properties), `tests/resources.rs`, the conformance suite, `scripts/try-credentials.sh` and a swarm of 20 runners ([16](16_testing.md#what-a-channel-shares)) |
| 6 | A grant says how far it reaches: `channel:web` is that channel alone and `channel:web/*` all below it; closing `--under`, a subscription and a policy on a path take both; grants from before were given their second half ([09](09_access.md#which-channels)) | built 2026-12-23; tested in `stafet-core`, `stafet-proto`, `tests/access.rs` and the conformance suite, each rule by breaking it |
| 6 | Credential store: `stafet serve` runs OpenBao on its own database and master key, sets it up and keeps it running; every isolated runner has a secret's current value from its next attempt ([07](07_secrets.md#the-store)) | built 2026-12-22; tested in `tests/vault.rs` (a real OpenBao) and `scripts/try-credentials.sh`; shared by agents on a Mac and an Ubuntu laptop before resources replaced how it is shared ([16](16_testing.md#on-linux-and-across-two-computers)) |
| 6 | An orchestrator outside the board: a coding agent with an account (`svc:`) makes its channel, gives access, registers and runs its workers, posts tasks and answers them, all with the CLI; a service account can be a channel's poster, and `stafet tail --wait` tells it what its workers did ([15](15_cli.md), [`skills/stafet-swarm`](../skills/stafet-swarm/SKILL.md)) | built 2026-12-22; tested in `tests/channels.rs` and `stafet-cli/tests/errors.rs`, and run whole twice: with scripts, and by a Claude Sonnet agent that had only the skill (scripted workers, one run) |
| 6 | A fleet with no step per swarm: a runner serves every agent of its account that matches its patterns (`agent:web/*`, [09](09_access.md#patterns)); a git repo is cloned by the agent with a secret its channel shares and nothing set on any machine ([07](07_secrets.md#git)); channels are closed when their work is over (`stafet channel close`); each ID has a request rate ([19](19_operations.md#rate-per-id)). With 100 runner processes set up first, every task of new swarms, a new kind of worker and a new repository was done with nothing run on or for any runner; 40 channels were made and closed in a minute (190 tasks done, 10 canceled by closing, no runner error) | done; on two computers too ([16](16_testing.md#on-linux-and-across-two-computers)) |
| 6 | Agents that hear each other: a message says which task and attempt wrote it; a reply reaches the one session that holds the task, during its turn where the harness can be steered ([14](14_bridges.md#what-reaches-a-harness-at-work)); an orchestrator passes on what workers say (the skill); the results a task needs are in its brief ([13](13_runner.md#the-brief)); `stafet serve` routes open tasks and fills feeds with no helper ([19](19_operations.md)) | built 2026-12-24; tested in `stafet-bridge/tests/acp.rs`, `tests/task_followups.rs`, `tests/review_brief.rs` and the e2e tests, each rule by breaking it, and in a lab with scripted harnesses |
| 7 | SDKs, web view | done; [17](17_sdks.md), [18](18_web_view.md) |
| 8 | Conformance (86 scenarios) and the run against Vercel's board (300 sequences) | done; [16](16_testing.md) |
| 8 | Fault, load and secret-theft tests (`scripts/experiments.sh`) | done; [16](16_testing.md) |
| 8 | Benchmark after the identity rework, against `main` the same day (E19): no measurable loss in completions up to 400 tasks a second, 24 to 32% fewer past saturation; 2 to 4 µs a policy weighed; a `forbid` ends claims within one renewal; faults F1 to F8 pass. Two causes of the extra cost are named, not fixed | done 2026-12-22, on a machine with other work on it; [`e19/README.md`](../research/stafet-experiments/e19/README.md), [16](16_testing.md) |
| 9 | Independent review | done; 8 defects found and fixed, each with a test (`tests/review_*.rs`) |
| 10 | Linux: the sandbox limits the network to the board and the proxy as on macOS, containers run as the runner's user, a server takes all the open files it may, a git host that is away costs a pinned agent no attempt | done; every Rust suite, and swarms shared with a Mac, on Ubuntu 26.04 ([16](16_testing.md#on-linux-and-across-two-computers)) |
| 10 | Operations page, Dockerfile, compose, CI | the image and the compose file run on Ubuntu, with TLS and the credential store; the CI workflow has not run |

`scripts/demo.sh` works: a server, a runner, and scripted agents, with a
task routed and a feed filled by the server, with no model.

## Next, in order

Nothing here blocks a trial with a few people and tens of agents.

1. Real work with Claude Code through `stafet acp` ([14](14_bridges.md)): only
   three tasks of under a minute were tried. Ask the owner first.
2. Run the CI workflow once.
3. Idle listeners cost Postgres reads: 5,000 waiting claims are 508
   transactions a second, where the goal was under 50 ([16](16_testing.md#load)).
   One read shared by a copy's streams removes part of it; claims that come
   back less often, the rest.
4. Erase what is in closed channels after a while, if the owner wants it:
   nothing is deleted today, and with a channel per swarm that adds up.
5. Past saturation (about 970 tasks a second on one machine) throughput falls
   instead of holding level. Refuse early rather than queue.
6. `GET /agents`, `/service-accounts`, `/sessions`, `/hooks`, `/grants` and `/teams` have no pages of their own ([08](08_identity.md) covers the first two).
   Since the identity rework (stages 1 and 2) a runner has no name or key: it runs as an account and opens a session. An agent owned by a team (applied before it) keeps its row but no session can claim it until an account applies it again; `host` grants, `pool`s and the `runners` table are unused and ignored. Unverified: service-account login on a second machine by hand (the CLI flow is only tested through the server and the e2e's person login), and the `session` timeout of 120 s under a stalled server. Unused since stage 2: `channel_settings.dispatch` and `agents.polled_at` (no longer written or read); `agent_versions.digest` is null on older rows and worked out when read.
   Stage 4 (authorization foundation): a migration copied each agent's `read`, `post` and `label` grants to its owner account, if the owner is a `user:` or `svc:` and the row is not already there. Not copied: `manage` rows (no agent manages, and a person should not gain what an admin gave a machine), and grants of an agent a team owned (no account to give them to): those agents read nothing until an account applies them and the owner is granted. The agents' old rows stay in `grants` and are ignored; board helpers keep theirs. A hook made by an agent acts for that agent's owner; one with none is refused until set again. Channels that already existed have no opener, and tasks made before have no origin; a rule matches nobody for them. An admin's agent reads and posts everywhere but never manages. Unverified: upgrading a database with real legacy data (the migration is tested on rows written by hand); the e2e and demo scripts with agents whose owner lacks grants.
   Stage 5 (policies): the first start turns a board's `takes_from` lists, joins and hooks into policies, once ([20](20_policies.md#boards-from-before)). `instruct` grants written by hand are not converted (the server warns), a listed hook's tasks become data, and an agent applied or joined through the old release after that start must be applied or joined again. An agent takes only its owner's own tasks unless a policy says more, and one owned by a team takes nothing. Unused since: `instruct` rows, `channel_members`, `channel_settings.join_policy`. Unverified: a database with real data from before; the old binary running beside the new one (its tables are only added to, but it was not run); the cost of the two extra queries a renewal makes, under load; a run with a real runner on two machines. What the default does not cover is listed in [20](20_policies.md).
   Stage 3 (credentials on the runner, channel needs): a credential lives in `runner.yaml` (since then, or in the store: row above) and is served by the runner's proxy only while its claim is live; the board sees no value, and the `/secrets` routes, the `use` verb, `secret:` resources and grant `conditions` are gone from the protocol. Unused since stage 3: the `secrets`, `secret_versions` and `secret_audit` tables and `grants.conditions` (rows ignored, never dropped). The audit of use is `credential_uses`, written from the runner's batched reports; entries unsent when a runner dies are lost. Sessions state credential names; claims skip agents and tasks the session cannot fill; candidates mark an agent offline when no live session fills the channel's needs. Unverified: a real runner against a real board with a credential end to end outside the tests (the demo uses a scripted upstream); the Linux sandbox and real container daemon with credentials.
7. Changing a trust rule to point at another principal locks only the new
   one ([access/names.rs](../stafet-server/src/access/names.rs)).
8. Before a second release: run the old binary while the new one migrates.
9. Proposed, waiting for the owner's go-ahead: an orchestrator answers its
   workers' questions, and can itself fail safely ([plan](reference/questions-plan.md)). Its stage 1, only a
   person clears an approval, is built.
10. A claim sorts every ready task of its agent, so a deep queue slows it: 784
   tasks a second where 1,300 were seen. The query to use instead is measured
   ([16](16_testing.md#what-was-wrong-with-the-first-run)).
11. Runners that know their machine's load. Asked for by the owner; to be
   designed together after the wildfire run is reviewed, not started.
   - A runner looks at its machine's processor, load and memory before it
     claims, and leaves a slot empty when the machine cannot carry it.
     `slots` becomes the most it may run, not what it always fills.
   - The board shows this for every running runner, so an orchestrator or a
     person can see it without access to the machine.
   - Why: in that run five more slots took one machine from a load of 7 to 87
     on 12 cores. The orchestrator learned of it 15 minutes later, from a
     worker's message.
   - To think through: work that turns heavy after it was claimed, what a
     machine shared with other programs counts as full, limits that need no
     setting up, and what the router does with an agent whose runners all
     hold back.
12. Also found in that run: an open task waiting for a slot goes back to its
   author as "none claimed it" after a minute or two. `busy` compares an
   agent's own claims with its runners' slots
   ([sweep.rs](../stafet-server/src/route/sweep.rs)), so agents that share
   full runners all look free.
13. Capabilities of machines. Asked for by the owner. Designed with 11 and 12 as one
   thing, and its rule tried on a real board: [the plan](reference/placement-plan.md),
   waiting for the owner's go-ahead. What it had to answer:
   - Not every machine has a browser or can run Linux work. A runner says what
     its machine can do, a task or an agent says what it requires, and a
     runner claims only what it can do.
   - Today a session's labels are only shown, so nothing uses them to place
     work. Only credentials do: a claim skips a task whose credentials the
     session lacks. Capabilities should be one more use of that check and of
     the labels, not a second system.
   - To think through: what a runner can find out by itself (system,
     processor, graphics chip) and what must be written down; that the test is
     what the sandbox can reach, not what the machine has; whether the
     requirement belongs to the agent, the task or both; and how the author
     learns that no live runner can do a task, instead of it waiting for ever.

Approvals: a harness's `ask` is a structured request, only a user approves
it, and the next run allows exactly that once ([14](14_bridges.md)); the
webhook is a subscription ([11](11_webhooks.md#approvals)). Tried only with
the scripted harness.

## Not verified anywhere

- Claude Code through `stafet acp` on a task longer than a minute, its approvals,
  and any other harness. Ask the owner before running one.
- The CI workflow. A runner with container isolation against a real board.
- The credential store with copies on separate machines, over days, behind a
  TLS proxy, or through an OpenBao upgrade; its effect
  on the log's delay.
- Login against a real identity provider. One that drops the nonce in its
  device flow will be refused.
- The S3 file store, and TLS to Postgres.
- More than two copies, copies on separate machines, full disks, and runs over a few
  minutes.
- ML-DSA and AES-GCM against NIST's vectors.

## Writing tests

Events become visible late while any transaction is open on the Postgres
server, another database's included. Read them with `TestCaller::events`, or
call `stafet_testkit::settled` first. A plain read fails now and then.

## For the owner to decide

- The licence. `Cargo.toml` says Apache-2.0 as a placeholder, the TypeScript
  SDK says unlicensed, and there is no LICENSE file.
