# 07 Secrets and credentials

*The file is still `07_secrets.md` because other pages link to it; the page is
now about credentials.* A walk-through for newcomers is
[reference/shared-resources.md](reference/shared-resources.md).

Stafet never writes a secret to the log, a task or a prompt, and **no
credential's value ever passes through the board**. It lives in one of two
places:

- [**The store beside the board**](#the-store): OpenBao, which `stafet serve`
  runs by itself. Set a credential once, from anywhere; every runner that may
  use it gets the current value at its next attempt.
- [**A runner's own config**](#credentials-in-the-runners-config), for a value
  that must not leave one machine. It comes first where both have the name.

The board knows a credential's *name*, whose it is and what it is limited to,
which agents declare it, which channels need it, and what the runner reports
of its use. (Webhook signing secrets are the one thing the server itself
seals: [below](#at-rest).)

## The store

Two things turn it on: the `bao` program on the server's `PATH`
(`scripts/get-bao.sh DIR` fetches the tested version; the image has it) and

```bash
export STAFET_VAULT_URL=https://stafet.example.com:7173
```

which is where people and runners reach it. `serve --dev` needs only the
program. Then, as any person:

```bash
stafet credentials set GITHUB_TOKEN --host api.github.com < token
```
```bash
stafet credentials set GITHUB_TOKEN < new-token
```

The second changes the value and keeps the rest. So does a change to a limit:
`--path /repos/acme` leaves the hosts and methods as they were, and `--path any`
lifts it. No runner is edited or restarted for either. If the store is away, `set` waits
for it up to a minute.

A task already waiting for a credential starts within 30 seconds of it being set or
shared (a runner's `claim_wait`), not at once: a claim that is waiting is not
woken by it.

### Whose a name is, and who may use it

A name belongs to the account that keeps it, so two people may each have a
`GITHUB_TOKEN`. An agent gets, for a name it declares or its channel needs:

1. its owner account's own, if there is one;
2. otherwise the one shared (`--share`) with the agent, its owner, or a team
   its owner is in;
3. **nothing, if several of that name are shared with it.** Picking one would
   let whoever shares next decide which account the agent acts as. Its owner
   settles it by keeping one of their own.

The rule is `stafet_core::choose_credential`. `stafet credentials list` shows
which of your agents use which. `--owner svc:ci` keeps one for a service
account you manage; nobody, an admin included, puts one in another person's
hands. A credential can be shared only with an agent, service account or team
that exists, and removing an account or agent ends what it kept and was given,
so a name made again starts clean. An admin sees all of them and may remove
any, and still sees no value.

Limits (`--host`, `--method`, `--path`) and `--expose` mean what they do
[below](#credentials-in-the-runners-config). Only a runner that isolates its
agents (`isolation: sandbox` or `container`) gets stored credentials: without
that the agent could take the value from the runner.

### How a value travels

```
person ── what it is ──> board ── a pass to write ──> person ── value ──> store
runner ── its live claim ──> board ── a pass to read ──> runner <── value ── store
```

A **pass** is a token the board signs (EdDSA, 60 seconds) for one credential
and one thing, read or write. The store checks the signature and opens that one
path. The board gives a read pass only to the account whose session holds the
task's live claim, at its current epoch, and only for names the agent declares
or its channel needs. An attempt token gets none: the agent has it. The runner
asks at the start of each attempt. If the store does not answer, or has no value for the name yet (`set` tells the board first), it waits up to
a minute, then releases the task, which does not count as an attempt.

A value replaced is overwritten, not kept as an old version. A removed one is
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
  credential is listed.
- **Its log and its audit** of every request go to the server's output. Values
  and tokens in it are hashed.

The code is `stafet-server/src/vault` and `credentials/stored.rs`.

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
1 to 64 characters, and is the same name an agent declares and a channel
needs. `STAFET_PROXY_<NAME>` is the name in upper case, other characters as
`_`. The runner refuses to start on a config where a proxied
credential has no `hosts`, where `agents` names an agent the runner does not
run (it takes names and [patterns](09_access.md#patterns), such as `agent:web/*`),
or where a proxied credential would run with `isolation: none` and
`allow_unisolated` is not set (checked again when an attempt starts). The
limits are the runner owner's, never `agent.yaml`'s: whoever edits that file
could otherwise send the value to a host of their own.

### Git

**`git clone https://github.com/acme/web` just works** for an agent that has a
credential whose hosts include `github.com`, and so do `fetch` and `push`,
`git@github.com:acme/web` and `ssh://git@github.com/acme/web`. The agent never
sees the token, and nothing is set on the machine.

```bash
stafet credentials set GITHUB_TOKEN --host github.com --path /acme < token
stafet channel set swarms/shop --need "GITHUB_TOKEN=read and push acme/shop" \
  --description "Code: https://github.com/acme/shop"
```

Beside `STAFET_PROXY_<NAME>` the runner sets git's own `url.….insteadOf` in the
attempt's environment (`GIT_CONFIG_COUNT` and its keys), one for each host and
path of the limits, so git reads those URLs as the proxy's address while the clone's
`origin` stays the real one. A host given as `*.x` has no one address and is left
out. Git's requests carry the value as the password of `x-access-token`, since git
hosts refuse a bearer token; GitHub names that user and others are said to take any,
which is not tested. The limits hold as for any request:

- `--path` takes whole segments, so `/acme` is every repo of `acme`, and one repo is
  `/acme/web.git` (then use that URL).
- Cloning sends `POST` too, so `--method GET` stops it. To read and not push,
  keep a read-only token.

With `--expose`, the agent has the value and git is its own affair. Without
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
  (`fetches`). Names only, never values. What the store gives an agent is
  looked up at each claim, so a credential added later counts from the next one.
- The runner **refuses to start** when the current declaration of an agent it
  runs names a credential it cannot fill, and says which.
- The server enforces the same at claim: a claim through a session skips an
  agent whose claimed version declares a name the session cannot fill. A
  claim made by an agent or person for itself (no session) is not checked: no
  runner is there to state anything.

## Channel needs

A channel setting `needs`: a list of `{name, description}` (description one
line, 1 to 200 characters, at most 50 needs per channel). Inherited like the
other settings: a child **adds** to its ancestors' needs, and a name restated
lower down **replaces the description** (keeping its place). `PUT
/channels/…/settings` with `needs` omitted keeps them; `[]` clears the
channel's own.

A claim through a session **skips tasks whose channel needs a name the
session did not state**; the task stays ready for others (it is added to the
claim's skip list, so a pile of such tasks does not hide the ones the session
can take). The response's `channel` shows the channel's description and its
needs; the runner puts them in what the agent is shown, and loads the union
of the agent's `run.secrets` and the channel's need names.

The route's candidates (`GET /route/tasks/{id}`) set `online: false` for an
agent none of whose live sessions can fill the channel's needs: one settings
load and one query over the sessions, so it is cheap.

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
- `stafet credentials uses` reads it.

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
rest](#at-rest). Nothing reads or writes them: migrations only add. The `use`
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
