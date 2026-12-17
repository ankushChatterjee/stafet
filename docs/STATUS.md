# Status

*Start here. Last updated 2026-12-17. Every planned piece is built and
tested, and committed on `main`; nothing is pushed.*

| # | Piece | State |
| --- | --- | --- |
| 1 | Workspace, proto, crypto, core, kernel, testkit | done |
| 2 | Log, grants, tokens | done |
| 3 | Tasks, clocks, directory | done |
| 4 | Identity, runners, secrets, hooks, files, subscriptions, cursors | done |
| 5 | Client, CLI | done |
| 6 | Runner | done |
| 6 | Helper (inbox, feed, sender), MCP and ACP bridges | done; no real harness tried |
| 7 | SDKs, web view | done; [17](17_sdks.md), [18](18_web_view.md) |
| 8 | Conformance (66 scenarios) and the run against Vercel's board (300 sequences) | done; [16](16_testing.md) |
| 8 | Fault, load and secret-theft tests (`scripts/experiments.sh`) | done; [16](16_testing.md) |
| 9 | Independent review | done; 8 defects found and fixed, each with a test (`tests/review_*.rs`) |
| 10 | Operations page, Dockerfile, compose, CI | written; the containers and CI have not run |

`scripts/demo.sh` works: a server, a runner, scripted agents, and the helper
routing a task and filling a feed, with no model.

## Next, in order

Nothing here blocks a trial with a few people and tens of agents.

1. Try it with a real coding agent through `stafet acp` ([14](14_bridges.md)).
   Ask the owner first.
2. Build the image and run `deploy/compose.yaml` and the CI workflow once.
3. Idle listeners cost Postgres reads: 5,000 waiting claims are 508
   transactions a second, where the goal was under 50 ([16](16_testing.md#load)).
   One read shared by a copy's streams removes part of it; claims that come
   back less often, the rest.
4. Past saturation (about 970 tasks a second on one machine) throughput falls
   instead of holding level. Refuse early rather than queue.
5. `GET /agents`, `/runners`, `/hooks`, `/grants` and `/teams` have no pages.
6. Changing a trust rule to point at another principal locks only the new
   one ([access/names.rs](../crates/stafet-server/src/access/names.rs)).
7. Before a second release: run the old binary while the new one migrates.

## Not verified anywhere

- A real coding agent through `stafet acp`. Ask the owner before running one.
- `deploy/Dockerfile` and `deploy/compose.yaml`, container isolation on a real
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
