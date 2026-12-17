# 07 Secrets

Stafet never writes a secret to the log, a task or a prompt. The server gives
one only to the runner of a live claim, and records every time it does.

## Who holds the value

| | Kept by the runner (default) | `expose: env` |
| --- | --- | --- |
| The agent gets | a proxy's address, in `STAFET_PROXY_<NAME>` | the value |
| Can the agent leak it | no, if it is isolated from the runner | yes |
| The audit shows | the release, and each request the proxy made | the release |

## A release

`POST /secrets/{name}/release`, by a runner signed in as itself (not an
attempt token), in one transaction:

1. The task's claim is live, held for this agent through this runner.
2. `signature` is the runner's ML-DSA-65 key over
   `stafet-release-v1`, audience, runner, secret, task, epoch, mode, isolation
   and nonce, newline-separated. The nonce is from `/auth/challenge` and is
   used up. A stolen runner token is therefore not enough.
3. The agent's current declaration names the secret, with this mode.
4. The owner's `use` grant covers the agent, the mode, and the runner's pool
   if it lists pools.
5. For a kept secret, `isolation` is `container` or `sandbox`, or the grant
   says `allow_unisolated`. `user` is not enough: another OS user on the
   same machine can often still reach the runner.
6. The audit row is written. Then the value is returned, with the grant's
   limits for the proxy, and `Cache-Control: no-store`.

A refusal writes its audit row too, in a transaction of its own, with the
check that failed. It answers 403 with that reason, or 409 `stale_claim`
when the claim is not live. The epoch is never sent; the server signs over
the live claim's, so a signature for an earlier claim fails check 2.

The answer is never stored for a replay: a release cannot be repeated, since
its nonce is used up. The value is not logged, and is not in any error.

The runner reports what its proxy did with `POST /secrets/{name}/uses`, with
each renewal and when the attempt ends; the uses are added to the audit row
of its release for that task. Uses past a limit, the runner's 1,000 per
report or the row's 100,000, are counted in `uses_skipped` rather than
listed. Whoever
manages the secret reads `GET /secrets/{name}/audit`, newest first.

## The grant

`use` on `secret:NAME`, with conditions `hosts`, `methods`, `paths` (prefixes),
`pools`, `expose`, `allow_unisolated`. The limits are the owner's, never
`agent.yaml`'s: whoever edits that file could otherwise send the secret to a
host of their own.

Making a secret gives its owner, a user or a team the maker is in, `manage`
on it, so the owner writes `use` grants with `PUT /grants`. Conditions are
checked when the grant is written: hosts are lowercase names or `*.name`,
methods are upper case, paths start with `/`, pools are pool names. Only
`use` on a secret takes conditions. An admin's rights do not reach a
release: only a `use` grant does. A runner is in a pool when it may `host`
on it. Deleting a secret deletes its grants; its audit stays.

## At rest

Each version has its own AES-256-GCM key, wrapped by the master key, which is
read from `STAFET_MASTER_KEY_FILE` at start and is never in the database. The
additional data binds name and version, so rows cannot be swapped.
`stafet secrets rewrap` changes the master key without touching the values.
**Lose the master key and the values are gone.**

## Limits

- The agent can do anything the proxy allows while its task runs.
- The proxy removes the value from answers as it is, in base64 (standard or
  URL-safe, wherever it falls in a longer encoded string), in hex and
  percent-encoded, and refuses a compressed answer. Any other transform gets
  through: a host that echoes the value reversed, split with other text,
  encrypted, or compressed without saying so hands it to the agent
  (docs/16, "Secret theft"). Allow only hosts and paths that do not echo
  credentials.
- A compromised runner holds what it was given, and can misreport its uses.
- A compromised server can read every stored secret while it runs.
