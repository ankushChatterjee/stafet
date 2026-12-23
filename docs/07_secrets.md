# 07 Secrets and credentials

How agents get tokens and keys, where the values are, and who sees them. To give a
channel's agents one, read [21_resources.md](21_resources.md) first: that is all most
people need.

Stafet never writes a secret to the log, a task or a prompt, and **no
credential's value ever passes through the board**. It lives in one of two
places:

- [**The store beside the board**](#the-store): OpenBao, which `stafet serve`
  runs by itself. The secret of a channel's [resource](21_resources.md) is
  there, set once from anywhere; every attempt in the channel gets its current value.
- [**A runner's own config**](#credentials-in-the-runners-config), for a value
  that must not leave one machine. It comes first where both have the name.

The board knows a secret's *name*, the resource it opens, which agents declare it,
and what the runner reports of its use. (Webhook signing secrets are the one thing the server itself
seals: [below](#at-rest).)

## The store

Two things turn it on: the `bao` program on the server's `PATH`
(`scripts/get-bao.sh DIR` fetches the tested version; the image has it) and

```bash
export STAFET_VAULT_URL=https://stafet.example.com:7173
```

which is where people and runners reach it. `serve --dev` needs only the
program. Then, as anyone who may post in the channel:

```bash
stafet resource set swarms/shop repo url=https://github.com/acme/shop secret=@token
```
```bash
stafet resource set swarms/shop repo secret=@new-token
```

The second changes the value and keeps the rest. No runner is edited or restarted for
either. If the store is away, `set` waits for it for most of a minute.

A name an agent declares in `run.secrets` is filled from the runner's config, or else by
a resource of that name in the task's channel. Only a runner that isolates its agents
(`isolation: sandbox` or `container`) gets stored secrets: without that the agent could
take the value from the runner.

### How a value travels

```
person ── what it is ──> board ── a pass to write ──> person ── value ──> store
runner ── its live claim ──> board ── a pass to read ──> runner <── value ── store
```

A **pass** is a token the board signs (EdDSA, 60 seconds) for one credential
and one thing, read or write. The store checks the signature and opens that one
path. The board gives a read pass only to the account whose session holds the
task's live claim, at its current epoch, and only for the secrets of what the task's
channel shares. An attempt token gets none: the agent has it. The runner
asks at the start of each attempt. If the store does not answer, or has no value for the name yet (`set` tells the board first), it waits up to
a minute, then releases the task, which does not count as an attempt.

A value replaced is overwritten, not kept as an old version. One given with a new `url`
gets a new place in the store, so the old value is never sent to the new address. A removed one is
gone from the board at once and from the store within about two minutes, when
the last pass that could write it has run out.

### How it runs with nothing to look after

- **It is a child of `stafet serve`**, which writes its config, sets it up, and
  starts it again if it stops. A copy that finds one already answering at its
  address uses that one.
- **No database of its own.** It keeps two tables, `openbao_kv_store` and
  `openbao_ha_locks`, encrypted, in Stafet's database: one backup holds both.
- **No key of its own.** What unlocks it and what signs passes are both derived
  from the master key. [Changing the master key](19_operations.md#keep-and-restore)
  carries it along.
- **Several copies** each run one. One is active; the others hand it their
  requests and take over when it goes, in about 15 seconds after a crash.
- **A first setup cut short** is cleared and started again. This happens only
  before the store was ever ready (`credential_store` says so) and only while no
  secret is listed.
- **Its log and its audit** of every request go to the server's error output. Values
  and tokens in it are hashed.

The code is `stafet-server/src/vault` and `credentials/passes.rs`.

## Credentials in the runner's config

```yaml
credentials:
  GITHUB_TOKEN:
    source: { command: [vault, kv, get, -field=token, kv/github] }  # env | file | command
    agents: [agent:web/fixer]       # omitted: every agent of this runner
    hosts: [api.github.com]         # or *.example.com; lowercase
    methods: [GET, POST]            # omitted: any
    paths: [/repos/acme]            # whole-segment prefixes; omitted: any
    expose: false                   # true: the agent gets the value itself
    allow_unisolated: false         # a proxied credential under `isolation: none`
```

| | Proxied (default) | `expose: true` |
| --- | --- | --- |
| The agent gets | a proxy's address, in `STAFET_PROXY_<NAME>` | the value, in `<NAME>` |
| Can the agent leak it | no, if it is isolated from the runner | yes |
| Limits (`hosts`, …) | enforced by the proxy | not applicable |
| Sent as | `Authorization: Bearer <value>`, by the proxy | whatever the agent does with it |

A credential is one or the other, never both. A name is `[A-Za-z0-9_.-]`,
1 to 64 characters, and is the same name an agent declares or a channel's
resource has. `STAFET_PROXY_<NAME>` is the name in upper case, other characters as
`_`. The runner refuses to start on a config where a proxied
credential has no `hosts`, where `agents` names an agent the runner does not
run (it takes names and [patterns](09_access.md#patterns), such as `agent:web/*`),
or where a proxied credential would run with `isolation: none` and
`allow_unisolated` is not set (checked again when an attempt starts). The
limits are the runner owner's, never `agent.yaml`'s: whoever edits that file
could otherwise send the value to a host of their own.

### Git

**`git clone https://github.com/acme/web` just works** for an agent that has a
credential for it, and so do `fetch` and `push`,
`git@github.com:acme/web` and `ssh://git@github.com/acme/web`. The agent never
sees the token, and nothing is set on the machine.

```bash
stafet resource set swarms/shop repo url=https://github.com/acme/shop secret=@token
```

Beside `STAFET_PROXY_<NAME>` the runner sets git's own `url.….insteadOf` in the
attempt's environment (`GIT_CONFIG_COUNT` and its keys), one for each host and
path of the limits, so git reads those URLs as the proxy's address while the clone's
`origin` stays the real one. A host given as `*.x` has no one address and is left
out. Git's requests carry the value as the password of `x-access-token`, since git
hosts refuse a bearer token; GitHub names that user and others are said to take any,
which is not tested. The limits hold as for any request:

- Paths are whole segments. In a resource, `https://github.com/acme` is every repo of
  `acme`, and `https://github.com/acme/web` is one, with or without `.git`. In a
  runner's config, `paths` lists each form.
- Cloning sends `POST` too, so `methods: [GET]` stops it. To read and not push,
  keep a read-only token.

With `expose`, the agent has the value and git is its own affair. Without
isolation, git uses the logins of whoever runs the runner.

### The matching rule

`stafet_proto::credentials::may_use(agents, limits, agent, request)` is a
pure function: the agent is served by the entry, the host equals one of
`hosts` (case-insensitively), or is a name under a listed `*.name` (never the
bare `name`), the method is listed (or
none is), and the path is under one of `paths` **by whole segments** —
`/repos/acme` covers `/repos/acme` and `/repos/acme/x`, never `/repos/acmevil`.
It answers `Ok` or the first `Refusal` (`agent`, `host`, `method`, `path`).
It is in `stafet-proto`, not `stafet-core`, because the runner (a client crate)
may not depend on core; it is property-tested there.

### The proxy

One per attempt that has proxied credentials, on `127.0.0.1` and a random
port; each credential has its own random password and the agent gets
`STAFET_PROXY_<NAME>=http://127.0.0.1:<port>/<password>`, sending
`<that>/<host>/<path>`. The request checks, the redirect and echo handling
are in [13_runner.md](13_runner.md#the-credential-proxy).

**It serves only while the claim is live.** A gate, opened for a lease from
the attempt's start and extended by each renewal the board accepts, is shut
when a renewal is refused or the attempt ends. A shut or lapsed gate answers
403 "the claim has ended" and the refusal is audited. The gate measures
elapsed time on the runner (like the lease deadline it already keeps); the
database clock still decides whether the claim is live, and the gate only
stops *sooner* than the board would.

## Which sessions claim for which agents

- The agent's declaration lists names in `run.secrets` (names only: an old
  `{name, expose}` entry is read as its name; `agent.yaml` refuses it).
- At session open the runner states, per agent, the names it holds for that
  agent (`credentials` in `POST /sessions`), and whether it takes stored ones
  (`fetches`). Names only, never values.
- A runner that takes no stored ones **refuses to start** when the current declaration
  of an agent it runs names a credential it does not hold, and says which. One that
  does only warns: a channel may share it.
- The server enforces it at claim. For each agent, a claim through a session skips
  the channels where the session cannot fill a name the agent declares, or a secret
  the channel shares. A session that fetches fills all the channel's own. A task passed
  over stays ready for others. A claim that is waiting wakes when something is shared.
- A claim made by an agent or person for itself (no session) is not checked: no
  runner is there to state anything.

The route's candidates (`GET /route/tasks/{id}`) set `online: false` for an
agent none of whose live sessions can get the channel's secrets.

## The audit of use

The runner reports each use of a credential: its name (never the value), the
agent, task, epoch, host, method, path, and whether it was allowed or refused
and why. The board adds the account, the session and the time **on receipt,
by the database's clock**.

- `POST /credentials/uses` `{session, uses: [...]}` — the account's own
  session only, up to 500 per report.
- `GET /credentials/uses?account=&credential=&agent=&task=&limit=` — newest
  first; the account itself, whoever manages a `svc:` account
  (`manage` on it), and admins. Others get 403 for another's account.
- `stafet resource uses` reads it.

The runner queues reports off the proxy path: a batch every 2 seconds or at
500 entries, one report per session, and a flush (up to 5 seconds) when an
attempt ends. A failure is retried with the entries kept, in order. **What is
lost:** entries not yet sent when the runner process dies, or when the board
is unreachable until it dies; entries past a queue of 10,000 (the newest are
dropped, and counted in the runner's log). Times are those of receipt, so a
use reported late carries a late time.

## What is left unused

Unused since the identity rework: the `secrets`, `secret_versions` and
`secret_audit` tables (with `secret_audit.runner`), kept by the `secrets`
feature, which now only owns them and the keyring chores in [At
rest](#at-rest). So are `stored_credentials`, from when an account kept a credential and
shared it by name, and the `needs` of `channel_settings`: a
[resource](21_resources.md) is both. Nothing reads or writes them: migrations only add. The `use`
verb, `secret:` resources and `grants.conditions` that went with them are
covered in [09](09_access.md). The envelope encryption stays in
`stafet-crypto` because hook and subscription signing secrets use it.

## At rest

Hook and subscription signing secrets are sealed with a per-value AES-256-GCM
key wrapped by the master key (`STAFET_MASTER_KEY_FILE`), as in
[10_cryptography.md](10_cryptography.md). `stafet keys rewrap` changes the
master key without touching the values. **Lose the master key and those are
gone**, and so is every credential in [the store](#the-store).

## Limits

- The agent can do anything the proxy allows while its task runs.
- The proxy removes the value from answers as it is, in base64 (standard or
  URL-safe, wherever it falls in a longer encoded string), in hex and
  percent-encoded, and refuses a compressed answer. Any other transform gets
  through: a host that echoes the value reversed, split with other text,
  encrypted, or compressed without saying so hands it to the agent
  ([16_testing.md](16_testing.md), "Secret theft"). Allow only hosts and paths
  that do not echo credentials.
- A compromised runner holds what it was given, and can misreport its uses.
- **A compromised server can read every stored credential**: it holds the
  master key. Keep one that must survive that in a runner's own config.
- A value that a person must renew at its source still needs that person, once:
  the store hands out what it was given and does not make new ones.
- An `expose: true` credential is in the agent's environment for the attempt.
