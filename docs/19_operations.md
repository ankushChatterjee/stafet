# 19 Operations

Running an install: what to set, what to keep, what to watch.

## What there is to run

| Process | How many | Needs |
| --- | --- | --- |
| Postgres 17 or later | one | a disk you back up |
| `stafet serve` | any number, all alike | the database, the master key file |
| `stafet helper start` | none, one, or more | a token per part it runs |
| `stafet runner start NAME` | one per machine that runs agents | a login: a service account's key (`stafet service-account login`) on a server machine |

Only Postgres, the master key and the files folder hold anything you cannot
make again.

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

[`stafet-deploy/compose.yaml`](../stafet-deploy/compose.yaml) runs it in containers.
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

The CLI, runner and helper trust the system's CAs. For a private one, set
`SSL_CERT_FILE` to its certificate.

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
| Tasks in `blocked` | each waits for a person. The web view opens on them |
| Posts in the channel the helper's `notices` names | an event a follower gave up on |
| The oldest transaction in `pg_stat_activity` | it is how far readers are behind |

There are logs and no metrics endpoint. `RUST_LOG` sets the level. Tokens,
bodies and secret values are never logged.
