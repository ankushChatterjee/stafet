# 19 Operations

Running an install: what to set, what to keep, what to watch.

## What there is to run

| Process | How many | Needs |
| --- | --- | --- |
| Postgres 17 or later | one | a disk you back up |
| `stafet serve` | any number, all alike | the database, the master key file |
| `stafet helper start` | none, one, or more | a token per part it runs |
| `stafet runner start NAME` | as many as you want, on any machine that runs agents | a login (a person's, or on a server machine a service account's), and a `runner.yaml` that holds the credentials it may use |

Only Postgres, the master key and the files folder hold anything you cannot
make again on the server side. The values of credentials are held by nobody
but the machines that use them, in the files and commands their
`runner.yaml` names ([07](07_secrets.md)).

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

[`stafet-deploy/compose.yaml`](../stafet-deploy/compose.yaml) runs Postgres and a server in
containers; the image of its Dockerfile has every role (`serve`, `helper start`,
`runner start`), but no runner is in the compose file.
**Neither it nor [`stafet-deploy/Dockerfile`](../stafet-deploy/Dockerfile) has been built
yet**: no Docker was running where this was written.

## Settings of `stafet serve`

| Variable | Default | |
| --- | --- | --- |
| `STAFET_DATABASE_URL` | required | |
| `STAFET_LISTEN` | `127.0.0.1:7171` | |
| `STAFET_PUBLIC_URL` | from `STAFET_LISTEN` | What clients use. Runners sign it, so it must be the same on every copy |
| `STAFET_TLS_CERT_FILE`, `STAFET_TLS_KEY_FILE` | none | With both, TLS 1.3 with X25519MLKEM768 only |
| `STAFET_HOOKS_LISTEN` | none | A second address for webhooks, where classical TLS is allowed |
| `STAFET_MASTER_KEY_FILE` | none | Without it there are no hooks or subscriptions |
| `STAFET_FILES` | `stafet-files` | A folder, or `s3://bucket/prefix`. With more than one copy, use a shared one |
| `STAFET_OIDC_ISSUER`, `_CLIENT_ID`, `_SCOPES` | none | Sign-in by your identity provider. Without it, by invite |
| `STAFET_CA_FILE` | none | Extra CAs for fetching the provider's keys |
| `STAFET_POOL_SIZE` | 20 | Database connections per copy. Waiting clients hold none |
| `STAFET_BOOTSTRAP_ADMIN`, `_FILE` | `user:admin`, `./stafet-bootstrap-invite` | First start only |

`STAFET_LEASE_SECS` ([05](05_clocks.md)) and the `STAFET_ROUTE_*` and
`STAFET_SCORER_*` tuning variables ([06](06_handoff.md)) have defaults that
suit an install; they are described where they act.

The CLI, runner and helper trust the system's CAs. For a private one, set
`SSL_CERT_FILE` to its certificate.

## Runners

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
- **Credentials stay on the runner's machine.** Keep `runner.yaml` in your
  configuration management; keep the values where its `source` says (a file
  of mode 0600, a vault command), not in the file. A new machine needs its own
  copies. Nothing on the board has to be restored for a runner to work again.
- **The config is read once, at start.** A change to `credentials:` takes effect
  when the runner is restarted; it lets running attempts finish first (Ctrl-C
  once).
- **Lose a runner machine** and its running tasks come back after their
  leases run out; its audit entries not yet sent are lost ([07](07_secrets.md#the-audit-of-use)).

## TLS in front, or in Stafet

- **In Stafet:** set the two files. Nothing without the hybrid exchange can
  connect: browsers from 2024 on can, macOS's own `curl` cannot
  ([17_sdks.md](17_sdks.md) has a list).
- **A proxy in front:** Stafet speaks plain HTTP behind it and says so in its
  log. Which key exchange is used is then the proxy's doing. Let it hold
  requests for 60 seconds, and do not let it buffer `/v1/events/stream`.

## Keep and restore

- **Back up** the database, the files folder, and the master key file. Keep the
  key **apart** from the database's backups: together they are the secrets.
- **Restore** the database, start **one** copy and wait for it to be ready,
  then start the rest. It moves the log's position past the restored events
  ([03_log.md](03_log.md)).
- **Lose the master key** and every hook key and subscription
  key must be made again. Nothing else is lost.

**Change the master key:** put a new key on the first line of the file and keep
the old one below it, restart every copy, run `stafet keys rewrap`, and
then remove the old line. `stafet serve --check` says if a stored secret still
needs a key the file does not have.

## Upgrade

Replace one copy at a time. Tables change at start, under a lock, and only by
adding, so the old copies go on working meanwhile. Clients retry over a
restart. A runner's agents keep working while the server is away, up to their
lease of five minutes.

## Postgres

- **Open transactions delay readers**, on every database of the same server.
  Set `idle_in_transaction_session_timeout` (a minute is plenty), and do not
  run long reports on the primary.
- **Connections:** `STAFET_POOL_SIZE` times the copies, and a few more.
- **Growth.** Nothing is deleted: events, messages and settled tasks stay. No
  pruning is built. Watch the disk.

## Watch

| Look at | Because |
| --- | --- |
| `GET /readyz` | 200 when the database answers |
| `GET /healthz` | 200 when the process is up |
| 429 `busy` answers | the pool is too small, or Postgres too slow |
| 503 `unavailable` answers | Postgres is out of reach; clients try again by themselves |
| `stafet session list` (`--all` for an admin) | which runners are live, as whom, and with how many slots. An agent with no live session is offline |
| A ready task that no one claims | its agent has no live session, or none holds what the task's channel needs ([07](07_secrets.md#channel-needs)) |
| `stafet credentials uses` | refused uses show a credential asked for a host, method or path it is not allowed |
| Tasks in `blocked` | each waits for a person. The web view opens on them |
| Posts in the channel the helper's `notices` names | an event a follower gave up on |
| The oldest transaction in `pg_stat_activity` | it is how far readers are behind |

There are logs and no metrics endpoint. `RUST_LOG` sets the level. Tokens,
bodies and secret values are never logged.
