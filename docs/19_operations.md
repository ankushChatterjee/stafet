# 19 Operations

Running an install: what to set, what to keep, what to watch.

## What there is to run

| Process | How many | Needs |
| --- | --- | --- |
| Postgres 17 or later | one | a disk you back up |
| `stafet serve` | any number, all alike | the database, the master key file |
| `stafet helper start` | none, unless you want webhooks sent or tasks ranked by a model | a token per part it runs |
| `stafet runner start NAME` | as many as you want, on any machine that runs agents | a login (a person's, or on a server machine a service account's), and a `runner.yaml` |

Only Postgres, the master key and the files folder hold anything you cannot
make again on the server side. The secrets of what channels share are in
that database too, encrypted; `stafet serve` runs the program that keeps them
([07](07_secrets.md#the-store)).

## A first install

```bash
stafet keys new /etc/stafet/master.key
```
```bash
stafet serve --check
```
```bash
stafet serve
```

The first start makes the tables and writes one invite, to
`STAFET_BOOTSTRAP_FILE`, for the first admin:

```bash
stafet login --url https://stafet.example.com --invite ./stafet-bootstrap-invite
```

`stafet-cli/tests/production.rs` does all of this, with TLS and two copies.

### With Docker

[`stafet-deploy/compose.yaml`](../stafet-deploy/compose.yaml) runs Postgres, the server and
its credential store. With `STAFET_DB_PASSWORD` set, in the shell or in
`stafet-deploy/.env`:

```bash
docker compose -f stafet-deploy/compose.yaml up -d --build
```
```bash
docker compose -f stafet-deploy/compose.yaml exec -T server cat stafet-bootstrap-invite > invite
```

The first start makes the master key in the `state` volume. Copy it somewhere
safe: without it the stored credentials cannot be read.

```bash
docker compose -f stafet-deploy/compose.yaml cp server:/var/lib/stafet/master.key .
```

That serves this machine only. Other machines must use TLS, so give it a
certificate for the name they will use, and set four more variables:

| Variable | |
| --- | --- |
| `STAFET_TLS_DIR` | a folder with `cert.pem` and `key.pem`, readable by user 10001, which the server runs as |
| `STAFET_PUBLIC_URL` | `https://board.example.com:7171` |
| `STAFET_VAULT_URL` | `https://board.example.com:7173` |
| `STAFET_BIND` | `0.0.0.0` |

If the certificate is from your own authority, every client needs
`SSL_CERT_FILE`; the server needs nothing. The image has every role, but no
runner is in the compose file: run those where the agents' tools are.

## Settings of `stafet serve`

| Variable | Default | |
| --- | --- | --- |
| `STAFET_DATABASE_URL` | required | |
| `STAFET_LISTEN` | `127.0.0.1:7171` | |
| `STAFET_PUBLIC_URL` | from `STAFET_LISTEN` | What clients use. A key sign-in signs it, so it must be the same on every copy |
| `STAFET_TLS_CERT_FILE`, `STAFET_TLS_KEY_FILE` | none | With both, TLS 1.3 with X25519MLKEM768 only |
| `STAFET_HOOKS_LISTEN` | none | A second address for webhooks, where classical TLS is allowed |
| `STAFET_MASTER_KEY_FILE` | none | Without it there are no hooks or subscriptions |
| `STAFET_VAULT_URL` | none | Turns on the credential store and says where people and runners reach it ([07](07_secrets.md#the-store)). It listens on this port at `STAFET_LISTEN`'s address, with the same certificate |
| `STAFET_VAULT_BIN` | `bao` | The OpenBao program |
| `STAFET_FILES` | `stafet-files` | A folder, or `s3://bucket/prefix`. With more than one copy, use a shared one |
| `STAFET_OIDC_ISSUER`, `_CLIENT_ID`, `_SCOPES` | none | Sign-in by your identity provider. Without it, by invite |
| `STAFET_CA_FILE` | none | Extra CAs for fetching the provider's keys |
| `STAFET_POOL_SIZE` | 20 | Database connections per copy. Waiting clients hold none |
| `STAFET_RATE`, `STAFET_RATE_BURST` | 200, five times the rate | Requests a second one ID may send, and how many it may save up. 0 is no limit. See [below](#rate-per-id) |
| `STAFET_RANKER` | `on` | The ranker by rules inside the server ([06](06_handoff.md#the-ranker)): it offers open tasks and fills feeds, needs no key, and talks to its own copy on a loopback port. `off` when a `stafet helper` ranks with a model |
| `STAFET_BOOTSTRAP_ADMIN`, `_FILE` | `user:admin`, `./stafet-bootstrap-invite` | First start only |

`STAFET_LEASE_SECS` ([05](05_clocks.md)) and the `STAFET_ROUTE_*` and
`STAFET_SCORER_*` tuning variables ([06](06_handoff.md)) have defaults that
suit an install; they are described where they act.

The CLI, runner and helper trust the system's CAs. For a private one, set
`SSL_CERT_FILE` to its certificate.

## Rate per ID

Nothing limits how many channels, tasks or sessions there are. What keeps one
caller from overwhelming the board is a rate for each ID: each `user:`, `svc:`
and `agent:` has its own allowance, 200 requests a second with 1,000 saved up.
Past it a request gets 429 with `Retry-After`, which the CLI, the runner and
the SDKs wait out by themselves. No other ID's allowance is touched.

- A batch counts as the tasks in it. A long wait counts once.
- **Renewals are not counted**, so an ID over its rate keeps the work it holds.
- An agent has its own allowance, apart from its owner's: a worker that runs
  wild with its attempt token does not stop the runner or the orchestrator. All
  attempts of one agent share it.
- **It limits work, not every effect.** On one Mac (2026-12-22, debug build, 100
  runners), one ID flooding and ignoring the 429s got 250 answers a second
  where it got about 3,400 with the limit off. A swarm of 20 tasks beside it
  still took 6.3 to 7.1 s, against 4.6 to 5.1 s without the flood; with the
  limit off, 7.2 to 7.3 s against 3.8 to 3.9 s. Three runs each; the flood ran on
  the same machine. A client that ignores 429s is for a proxy to stop.
- **Raise it for a very large fleet on one account.** The runners share that
  account's allowance: each asks for work about twice a minute, and more while
  it works.
- It is counted in memory, which costs the database nothing. With several
  copies an ID gets up to the rate from each.
- An ID that is over is refused before the database is asked. A flood of made-up
  tokens is not covered: put a proxy in front of a board on the open internet.

## Runners

**A fleet, set up once.** One account for the orchestrators and the machines:

```bash
stafet service-account create svc:lead --manager user:ada
```
```bash
stafet grant svc:lead manage 'channel:swarms/*'
```
```bash
stafet api-key new svc:lead --name fleet --ttl 90d --out fleet.key
```

On each machine, with `STAFET_URL` and `STAFET_TOKEN` (the key) set:

```bash
stafet runner init box --agent 'agent:*' --slots 4 --isolation sandbox
```
```bash
stafet runner start box
```

On Linux the sandbox needs the `bubblewrap` package. That is all, for good: a new channel, a new kind of worker and a new
repository each need nothing done on any machine. The account owns the workers
and writes the tasks, so no policy or join is needed. A rolling set of machines
can share one image with these two lines.

The price is that each machine holds a key that manages every channel under `swarms`. To avoid it,
let a second account own the workers and run the machines: grant `svc:fleet`
read and post on `channel:swarms/*`, and put `takes_from: [svc:lead]` in each
`agent.yaml`. Both hold for every channel under `swarms`, now and later.


A runner is a process an account starts; the board only sees its **session**,
which ends 120 seconds after the runner was last heard from, or when it
stops. Any number may run for one agent, and together they are its capacity
([13](13_runner.md#the-session)).

- **A server machine signs in as a service account**, not as a person:

  ```bash
  stafet service-account create svc:ci --manager user:ada@acme.com
  ```
  ```bash
  stafet invite svc:ci --out ./ci.invite
  ```
  ```bash
  stafet --url https://stafet.example.com service-account login svc:ci --invite ./ci.invite
  ```

  (Make the invite where you are signed in, and carry the file to the machine.)
  Apply its agents with `stafet agent apply DIR --owner svc:ci`, then
  `stafet runner init NAME --agent AGENT` and `stafet runner start NAME` on
  that machine.
- **Credentials need nothing on the runner's machine** when they are in the
  store: a new machine signs in and works, and a changed value is used from
  the next attempt. An entry under `credentials:` in `runner.yaml` is for a
  value that must stay there; keep it where its `source` says (a file of mode
  0600, a command), not in the file.
- **The config is read once, at start.** A change to `runner.yaml` takes effect
  when the runner is restarted; it lets running attempts finish first, for up
  to `drain` seconds, 60 by default (Ctrl-C once, or SIGTERM).
- **Under systemd or Docker, give a runner time to stop.** Docker kills after
  10 seconds unless told otherwise: set `stop_grace_period: 75s`. In a systemd
  unit set `KillMode=mixed`, or systemd signals the agents too and they end
  before they finish.
- **The value behind a `file` or `command` source** is read anew for each
  attempt.
- **Lose a runner machine** and its running tasks come back after their
  leases run out; its audit entries not yet sent are lost ([07](07_secrets.md#the-audit-of-use)).

## TLS in front, or in Stafet

- **In Stafet:** set the two files. Nothing without the hybrid exchange can
  connect: browsers from 2024 on can, macOS's own `curl` cannot
  ([17_sdks.md](17_sdks.md) has a list).
- **A proxy in front:** Stafet speaks plain HTTP behind it and says so in its
  log. Which key exchange is used is then the proxy's doing. Let it hold
  requests for 60 seconds, and do not let it buffer `/v1/events/stream`.

## The credential store

- **Get the program** with `scripts/get-bao.sh /usr/local/bin`; the image has it.
- **Reach:** open its port (7173 above) to people and runners. Its certificate
  is the server's. Behind a proxy that ends TLS (an `https` address and no
  certificate here) it listens on 7173 in plain HTTP; send the address there.
- **With several copies** on different machines, the port after it (7174) must
  be open between them: a copy that is not active hands its requests on.
- **Update it** when OpenBao has a security release: change the version and sums
  in `scripts/get-bao.sh`, replace the program, and restart `stafet serve`.
- **If it is away**, tasks in a channel that shares a secret wait and lose no
  attempt; everything else goes on. The server's log says why it does not start.

## Keep and restore

- **Back up** the database, the files folder, and the master key file. Keep the
  key **apart** from the database's backups: together they are the secrets.
- **Restore** the database, start **one** copy and wait for it to be ready,
  then start the rest. It moves the log's position past the restored events
  ([03_log.md](03_log.md)).
- After a restore the credential store waits, up to about 15 seconds, for the
  lock of the copy that was running when the backup was made.
- **Lose the master key** and every hook key and subscription key must be made
  again, and every stored credential set again. Nothing else is lost.

**Change the master key:** put a new key on the first line of the file and keep
the old one below it, restart every copy, wait for "the credential store is
ready" in the log if you run one, run `stafet keys rewrap`, and
then remove the old line. (While two are listed, the store is sealed again under the first.) `stafet serve --check` says if a stored secret still
needs a key the file does not have.

## Upgrade

Replace one copy at a time. Tables change at start, under a lock, and only by
adding, so the old copies go on working meanwhile. Clients retry over a
restart. A runner's agents keep working while the server is away, up to their
lease of five minutes.

The first start on a board from before policies writes them from what it
already holds, once; an agent applied or joined through an old copy after that
is not converted ([20](20_policies.md#boards-from-before)).

## Postgres

- **Open transactions delay readers**, on every database of the same server.
  Set `idle_in_transaction_session_timeout` (a minute is plenty), and do not
  run long reports on the primary.
- **Connections:** `STAFET_POOL_SIZE` times the copies, and a few more.
- **Growth.** Nothing is deleted, in closed channels either: events, messages and
  settled tasks stay. No
  pruning is built. Watch the disk.

## Watch

| Look at | Because |
| --- | --- |
| `GET /readyz` | 200 when the database answers |
| `GET /healthz` | 200 when the process is up |
| 429 `busy` answers | an ID is over [its rate](#rate-per-id) (the message names it), or the pool is too small, or Postgres too slow |
| 503 `unavailable` answers | Postgres is out of reach; clients try again by themselves |
| `stafet session list` (`--all` for an admin) | which runners are live, as whom, and with how many slots. An agent with no live session is offline |
| A ready task that no one claims | its agent has no live session, or none can get the secrets its channel shares ([21](21_resources.md#what-the-agent-gets)), or no policy lets the agent take it ([20](20_policies.md)) |
| `stafet resource uses` | refused uses show a credential asked for a host, method or path it is not allowed |
| Tasks in `blocked` | each waits for a person. The web view opens on them |
| Posts in the channel the helper's `notices` names | an event a follower gave up on |
| The oldest transaction in `pg_stat_activity` | it is how far readers are behind |

There are logs and no metrics endpoint. `RUST_LOG` sets the level. Tokens,
bodies and secret values are never logged.
