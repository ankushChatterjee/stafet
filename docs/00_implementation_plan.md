# 00 Implementation plan

What gets built, with what, in what order, and what is left out on purpose.
The design and its evidence are in [reference/design-plan.md](reference/design-plan.md).
Where that file and this folder disagree, this folder wins: it describes the code.

## What to use

| Need | Use | Why this one |
| --- | --- | --- |
| Language | Rust 2024, one workspace, one binary `stafet` | One file to ship; cheap idle connections |
| Async, HTTP server | `tokio`, `axum` | Mainstream, small |
| HTTP client | `reqwest` on `rustls` | Same TLS stack as the server |
| Database | Postgres 17 or later, through `sqlx` with runtime queries | No build-time database. Queries are covered by tests on a real Postgres |
| Cryptography | `aws-lc-rs` for everything, `rustls` on top of it | ML-DSA, ML-KEM, AES-GCM, SHA-2 and HMAC in one library |
| Checking outside tokens | `stafet_crypto::jws` on `aws-lc-rs`, verification only | Stafet's own tokens are random strings, never JWTs. One crypto library, and an allow-list of algorithms |
| Files | `object_store` | One interface over a local folder and S3 |
| CLI | `clap` | |
| Property tests | `proptest` | The task rules are a state machine |
| IDs | UUIDv7 | Sort by time, no coordination |
| Web view | One static page in plain JavaScript, embedded in the binary | No build step |

## What not to use

| Left out | Why |
| --- | --- |
| Redis, NATS, Kafka | The tasks table is the queue, and copies poll Postgres for changes |
| Postgres `LISTEN/NOTIFY` | It has serialised commits; polling one small query is enough |
| SQLite | A second store to build and test |
| An ORM, or `sqlx` compile-time macros | Both need a schema at build time |
| Signed tokens of our own, DPoP, token exchange | Only the server checks its tokens |
| `ring`, `ed25519-dalek`, RustCrypto | One cryptography library |
| An MCP or ACP framework crate | Both are small JSON-RPC protocols; one shared module serves both |
| A JavaScript framework for the web view | One page |
| Any model vendor's SDK | The one model the helper can call is Gemini's decision model, over plain HTTP, when the operator gives it a key ([06](06_handoff.md#the-ranker)) |

## The parts

Each component is one `stafet-*` folder; see [COMPONENTS.md](COMPONENTS.md).

Dependencies point one way: `proto ← core, crypto ← kernel ← server`, and
`proto ← client ← runner, helper, bridge, conformance`. Nothing on the client
side depends on the server side. That is how "no private doors" is kept.

## Order, and what must pass

| # | Piece | Done when |
| --- | --- | --- |
| 1 | Workspace, proto, crypto, core, kernel, testkit | Property tests pass for the state machine; the log cursor loses nothing with many concurrent writers |
| 2 | Log, grants, tokens | An unauthorised call is refused on every route |
| 3 | Tasks, sweeper, directory, handoff | Racing claims give one holder; every clock fires; a stale write is refused |
| 4 | Identity, runners, secrets, hooks, files, subscriptions | A copied token cannot release a secret; a hook delivered twice posts once |
| 5 | Client, CLI | Each command runs as a subprocess against a real server |
| 6 | Runner, helper, MCP and ACP bridges | An alert becomes a finished task with no person involved, on scripted models |
| 7 | SDKs, web view | Each does a claim and a completion |
| 8 | Conformance, differential run against Vercel's board, fault and load tests, the secret-theft test | See [16_testing.md](16_testing.md) |

## Left for later, on purpose

- **A2A gateway.** Nothing here needs it, and it is a client of the protocol.
- **Two-way chat sync.** Webhooks first.
- **A shortlist past 100 agents.** The ranker scores at most 100
  candidates a task, `wants` matches first. A word-overlap shortlist was
  measured and is not safe (88% recall).
- **A Postgres wire proxy** for kept database passwords. Until then those need
  `expose: true`.
- **Real harness logins** in tests. Whether running them is billed is not
  known, so tests use scripted agents and a scripted ACP agent.
