# 07 Secrets and credentials

*The file is still `07_secrets.md` because other pages link to it; the page is
now about credentials.* A walk-through for newcomers is
[reference/shared-resources.md](reference/shared-resources.md).

Stafet never writes a secret to the log, a task or a prompt, and since the
identity rework **the board does not hold secret values at all**. A
credential lives in the config of the runner that uses it. The board knows
its *name*, which agents declare, which channels need, which sessions hold,
and what the runner reports of its use. (Webhook signing secrets are the one
thing the server still seals: [below](#at-rest).)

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
run, or where a proxied credential would run with `isolation: none` and
`allow_unisolated` is not set (checked again when an attempt starts). The
limits are the runner owner's, never `agent.yaml`'s: whoever edits that file
could otherwise send the value to a host of their own.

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
  agent (`credentials` in `POST /sessions`). Names only, never values.
- The runner **refuses to start** when the current declaration of an agent it
  runs names a credential it cannot fill, and says which.
- The server enforces the same at claim: a claim through a session skips an
  agent whose claimed version declares a name the session did not state. A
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
gone.**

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
- An `expose: true` credential is in the agent's environment for the attempt.
