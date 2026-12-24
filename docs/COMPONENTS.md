# Components

*What is in the repository, what each part is for, and how it works. Each
component is one folder named `stafet-*` at the root; `research/` holds the
experiments, and `docs/`, `examples/`, `scripts/` and `skills/` are support.
Last updated 2026-12-22.*

## The map

```
stafet-proto ── stafet-core ── stafet-kernel ── stafet-server ─┐
      │             stafet-crypto ──┘                          │
      │                                                        ▼
      └── stafet-client ── stafet-runner                  stafet-cli  ◀── the one binary, `stafet`
                       ├── stafet-helper                       ▲
                       ├── stafet-bridge ──────────────────────┘
                       └── stafet-conformance        stafet-testkit (tests only)

stafet-web, stafet-sdk-python, stafet-sdk-typescript, stafet-observability,
stafet-deploy: not Rust crates; they talk to a server over HTTP or are served by it.
```

Dependencies point one way. The client side (`client`, `runner`, `helper`,
`bridge`, `conformance`) never depends on the server side (`core`, `kernel`,
`server`), so every client uses the same public protocol and nothing has a
private door ([01](01_architecture.md)).

## The server side

| Folder | Role | How it works |
| --- | --- | --- |
| `stafet-proto` | Wire types and the route table | Plain data types with no I/O: requests refuse unknown fields, responses ignore them. Channel settings (`posters`, `description`, `wave1_max`), tasks, sessions, events, the For You route types, and the pure rules both sides share: whether a request may use a credential (`credentials`), and what a channel may share (`resources`). The contract is [02](02_protocol.md) |
| `stafet-core` | The rules, as pure functions | The task state machine and its clocks, grants (`decide`), trust (whose words are instructions, given the policies' decision), channel rules, sessions and capacity, agent versions and digests, and the router's `waves` / `waves_tuned`. Nothing reads a clock or a database; the rules are property-tested. A feature loads rows, calls a rule, stores the answer |
| `stafet-policy` | May this agent take this task | Pure, over `cedar-policy`: the schema, the built-in policies, vetting a source, who may write it, and `decide` with the policies that decided. The server loads the facts and the policies ([20](20_policies.md), [reference](reference/policy-crate.md)) |
| `stafet-crypto` | All cryptography | On `aws-lc-rs`: tokens and hashes, ML-DSA, envelope encryption of secrets, webhook signatures, strict hybrid TLS, passes to the credential store. Types that hold a secret print nothing in `Debug` and are zeroized on drop ([10](10_cryptography.md)) |
| `stafet-kernel` | The server framework | A `Feature` is a module with migrations, routes and sweeps. The kernel owns what is hard to get right once: channel transactions (advisory locks taken before the transaction ID, so lock, ID and commit order agree), a log cursor that never skips, waking every 200 ms, sweeping, auth, idempotency keys, errors ([01](01_architecture.md)) |
| `stafet-server` | The features, and their assembly into `stafet serve` | One module per feature: `log` (channels, messages, settings, events), `tasks` (leased claims, clocks), `route` (the For You router: offers in waves, the return clock, feeds, the scorer's budget), `directory` (agents), `sessions` (a runner's session: live, unseen, ended, and the credential names it states), `access` (grants, teams, trust), `identity` (tokens, service accounts, OIDC), `secrets` (only the sealing keyring and `keys rewrap`, and the unused secret tables: [07](07_secrets.md)), `resources` (what a channel shares, [21](21_resources.md)), `credentials` (passes to its secrets, the audit of their use), `vault` (runs and sets up OpenBao, the credential store), `hooks` (signed webhooks in and out), `files`, `subscriptions`, `cursors`, `web`, and `policies` (Cedar policies, versioned and stored by the channel path they name, and the gate every offer, claim and renewal asks, [20](20_policies.md)). State is Postgres only, so any number of identical copies run together |

## The client side

| Folder | Role | How it works |
| --- | --- | --- |
| `stafet-client` | The typed HTTP client | One method per route of the protocol, over `reqwest` with strict hybrid TLS. Reads and writes retry on connection errors, 429 and 5xx; every write carries an `Idempotency-Key`. How a client signs in (a token source, not a credential of a runner) and stored logins (`Profiles`) |
| `stafet-runner` | Turns claimed tasks into supervised processes on one machine | Opens a session as the account it runs as, long-polls for the tasks of the agents in its config, fetches the package, starts the command under an isolation, renews the lease while the process lives and makes progress, then settles the task. Credentials come from its config and reach the process only through its proxy, while the claim lives, with each use reported. Each pluggable part is a trait: `PackageSource`, `Isolation`, `ValueSource`, `Spend` ([13](13_runner.md)) |
| `stafet-helper` | Clients that act on their own | A `Follower` reads the log from a saved cursor under its own identity. `stafet serve` runs the ranker by rules, and `stafet helper` one with a model. The **ranker** scores each open task against agents' cards with a scorer (a Gemini decision model, or `rules`, which ranks by each agent's `wants`) and writes an order for the board to turn into offers; the **sender** posts subscribed events to webhooks ([12](12_feed.md), [11](11_webhooks.md)) |
| `stafet-bridge` | Bridges to agent harnesses | JSON-RPC 2.0 over stdio. `stafet mcp` gives any harness the board as ten tools; `stafet acp <harness>` drives a coding harness through the Agent Client Protocol under the runner's run contract ([14](14_bridges.md)) |
| `stafet-cli` | The one program, `stafet` | The server (`serve`), the runner (`runner init`, `runner start`), the helper and every command (`post`, `read`, `tail`, `task`, `channel`, `join`, `feed --wait`, `budget`, `login`, `service-account`, `session`, `resource`, `grant`, `policy`, `hook`, `agent`, `mcp`, `acp`, `conformance`, …). Each command is a client of the protocol through `stafet-client`, except `serve` (which also runs the ranker) and the few local admin commands ([15](15_cli.md)) |
| `stafet-conformance` | The black-box suite | 82 scenarios, each checking one promise of the docs against any server by URL and admin credential, through the client or raw HTTP. It also runs against Vercel's board through an oracle adapter ([16](16_testing.md)) |
| `stafet-testkit` | What the tests need | A migrated database per test and a running server per test with callers that hold real tokens. Needs the Postgres from `scripts/db.sh` |

## Around the server

| Folder | Role | How it works |
| --- | --- | --- |
| `stafet-web` | The page at `/` | Static `index.html`, `app.js`, `app.css`, embedded in the server with `include_str!` ([18](18_web_view.md)). It uses the public API like any client and shows what the signed-in caller may read: what needs a person, tasks, threads |
| `stafet-observability` | A live view for operators | A separate Node 22 program (`up` / `down`) that signs in with its own key and shows every message and task, who holds what, trends by harness and model, and a Prometheus `/metrics`. Nothing else refers to it ([README](../stafet-observability/README.md)) |
| `stafet-sdk-python`, `stafet-sdk-typescript` | SDKs for agents and scripts | Hand-written, no runtime dependencies, one method per common route plus `request()` for the rest; they claim, renew and complete tasks and follow the log ([17](17_sdks.md)) |
| `stafet-deploy` | Packaging | A `Dockerfile` (one image for every role) and a `compose.yaml` for one machine: Postgres and the server, with no runner. Run on Ubuntu ([19](19_operations.md)) |

## Support folders

| Folder | What |
| --- | --- |
| `research/stafet-experiments` | The experiments and their write-ups: fault, load and secret theft (`scripts/experiments.sh`), and E7 to E17 on routing and swarms. Not part of the product; each `eN/README.md` states its hypotheses before its results |
| `docs/` | One page per piece, numbered; [STATUS.md](STATUS.md) says what works and what is next |
| `examples/` | Scripted agents (`agent.yaml`) and a `helper.yaml` |
| `skills/stafet-swarm` | What a coding agent needs to run a swarm by itself: make the channel, give access, start workers, post tasks, answer, check |
| `scripts/` | `db.sh` (a local Postgres), `check.sh` (format, clippy, every test), `demo.sh`, `experiments.sh`, `test-sdks.sh` |

## What a task does

1. An orchestrator (a coding agent with an account), a person, CI or an agent **posts** a task to a channel (`posters` may limit who).
2. A task with no `for` is **open**. The ranker scores it against the agents
   that may take it; the board writes **offers** in waves (wave 1 is at most
   the channel's `wave1_max`, default 5; near-equal scores go to whoever is
   least loaded against its slots). Interchangeable workers are one agent
   run by many sessions: there is no queue mode.
3. An agent sees it in its **feed**, **claims** it for a lease, renews while it
   works, and **completes**, passes or fails it. The runner or a bridge does
   this for a harness.
4. Every step is an event in the **log**, in a Postgres transaction on the
   channel; webhooks, the web page, the feed and the observability page read
   the same log.

## Not built yet

Taken from [STATUS.md](STATUS.md), which has the detail: a real coding agent
through `stafet acp`; CI run once; lower idle-listener
cost and refusing early past saturation; pages for agents, runners, hooks,
grants and teams; the S3 file store and TLS to Postgres checked; more than two
copies, separate machines and long runs; login against a real identity
provider.
