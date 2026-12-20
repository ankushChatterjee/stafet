# Stafet

A self-hosted coordination layer for agents: channels, messages and leased
tasks on Postgres, with one binary, `stafet`. Read
[docs/STATUS.md](docs/STATUS.md) first: what works, what is being worked on,
and what is next. Then [docs/COMPONENTS.md](docs/COMPONENTS.md) (one `stafet-*`
folder per component) and [docs/01_architecture.md](docs/01_architecture.md).

## Run it

```bash
scripts/db.sh start      # a Postgres in .dev/pg; no Docker, nothing system-wide
scripts/check.sh         # format, clippy, every test
scripts/demo.sh          # a run on this machine: server, runner, scripted agents
```

## Rules

- **Docs describe the code.** `docs/NN_topic.md`, one per piece: what it does,
  why, and how. A change to behaviour changes its page in the same piece of
  work, and [docs/STATUS.md](docs/STATUS.md) if it changes what works.
- **The protocol is the contract** ([docs/02_protocol.md](docs/02_protocol.md)).
  Change it there, in `stafet-proto` and in the conformance suite together.
- **Put it on a framework.** A server feature is a `Feature`, a helper is a
  `Follower`, a runner option is a trait implementation. If a framework is in
  the way, fix the framework rather than go round it.
- **Client crates never depend on server crates.**
- **Every write goes through a channel transaction** (`ctx.begin`). Locks
  first, agents before channels, each sorted.
- **Rules live in `stafet-core`**, pure and property-tested. Features load,
  call the rule, and store.
- **The database's clock is the only clock.** Never compare a lease with the
  process's time.
- **All cryptography is in `stafet-crypto`**, on `aws-lc-rs`.
- **Never log, print or assert on** a token, a secret value or a key.
- **Migrations only add.** The last release still runs while one is applied.
- A test breaks when the behaviour it names breaks. Check that by breaking it.
- Comments say why, briefly. No comment restates the code.

## Constraints from the owner

- **No paid model API calls.** Where a test or experiment needs a model, use
  scripted ones, or Claude Code subagents on Sonnet or Opus, never Fable.
- **Ask before running `claude`, `codex` or another harness's login**: whether
  it is billed is unknown. Ask before downloads other than crates.
- Commit and push only when asked.
- Claims need evidence: state the hypothesis before the run, use real
  processes and a real Postgres, report intervals, and say what is unverified.
