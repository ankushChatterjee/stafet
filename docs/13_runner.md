# 13 The runner

`stafet runner start` turns claimed tasks into processes on one machine, and
watches them. It runs **as the account that is signed in** (a person's login,
or a service account's key, API key or workload token) and has no identity
of its own; the server-side record of one run is its **session**. It knows nothing of routing, models or harnesses. The code is
`stafet-runner`; it talks to the board only through `stafet-client`.

## The session

On start the runner opens a session with `POST /sessions`: the account it runs
as, the agents of its config, its slots, and labels (`host` is the machine's
name, plus the config's `labels`). Every claim names the session, and the
server lets it claim only for agents its account owns. (To run a service
account's agents, sign in as that account: `stafet service-account login`.) The session is kept alive by the claim polls and lease
renewals themselves; the server marks it ended after 120 seconds without
either, and it comes back if the runner does. On stop the runner ends it. If
the server says `session_ended` the runner opens a new one and goes on. An
attempt token's `via` is the session's ID, which is what the audit and the
thread show for work done through it.

**Capacity.** An agent holds as many tasks at once as the slots of the live
sessions that run it, so more runners, or more `slots`, for the same agent
are more workers of one agent ([06](06_handoff.md#capacity)). A session that
lists several agents counts its slots in full toward each of them; one slot
takes whichever claim comes first, and the board's check under the agent's
lock keeps each agent within its own limit. `stafet agent list` shows the
total.

**An attempt runs on the declaration it was claimed with.** The claim's
answer carries the agent as declared at that moment (with its `version` and
`digest`, recorded on the task's `holder` too), and the runner starts the
package, command, credential names and limits from that answer alone. It
never asks the board for the agent again, so a version applied while the attempt runs
(or a rollback) changes the next claim, not this one. This is tested
(`tests/attempts.rs`).

## One slot

```
claim (long-poll) → fetch the pinned package → empty folder → credentials and proxy
  → start the command → renew while it lives and makes progress
  → check → settle → flush the audit, remove the workspace
```

Every step that fails settles the task with a reason. Nothing is left to the
lease unless the runner itself dies. A runner has `slots` of these, each
claiming for the runner's `agents` with `claim_wait` seconds of long-poll.

| Trait | Job | Comes with |
| --- | --- | --- |
| `PackageSource` | the agent's folder at its pin | git by the pin's URL, checked against its commit and SHA-256 |
| `Isolation` | what it can reach on the machine | `none`, `sandbox` (Seatbelt on macOS, bubblewrap on Linux), `container` (Docker or Podman) |
| `ValueSource` | where a credential's value comes from | `env`, `file`, `command` (so Vault is `vault kv get …`) |
| `Spend` | what the attempt has spent, sent with each renewal | `SpendFile`: a number in `$HOME/.stafet-spend` |

**An attempt starts in a new empty folder**, removed when it ends. There is no
setting for where its work comes from. A repo is a shared resource like any
other: the channel's description or the task says where it is, a credential in
the store opens it, and the agent runs `git clone`
([07](07_secrets.md#git)). So a new repo needs nothing done on any machine, and
neither would anything that is not git. The cost is that each attempt clones
over the network; `--depth 1` keeps it small.

A pinned agent's own folder (`stafet agent apply --pin`) is the one thing the
runner fetches: the one commit, from the URL in the pin with the machine's own
git login, into `packages/<sha256>` under the work folder. It checks that `HEAD`
is that commit and that the tree hash matches before moving it into place.

**A git host that is away costs a pinned agent no attempt.** Like the credential store, it
is waited for, for a minute; then the task is given back uncounted, and is
claimed again. Which failures mean "away" is read from git's own words
(`error.rs`): no connection, no such host, a 429 or a 50x. Any other, such as a repo that does
not exist, fails the attempt. For an agent's own `git clone` it is the command
that decides: `git clone … || exit 75` gives the task back uncounted.

Each credential is read by the runner when an attempt starts, from its
`source` in the runner's config or, for a name that is not there, from the
store beside the board ([07](07_secrets.md); a walk-through is in
[21](21_resources.md)): the union of the agent's
`run.secrets` and the secrets its channel shares. It takes from the store only
with an `isolation` other than `none`, so most runners need no `credentials:`. A name the runner does
not hold for the agent fails the attempt with a message naming it, never a
value. Before any claim a runner that takes none from the store checks the current
declaration of each agent it runs and refuses to start if one names a credential it
cannot fill.
At session open it states the names held per agent. What the agent is shown
(`STAFET_BRIEF`) starts with the channel's description and what it shares, each secret with
how to reach it; `STAFET_RESOURCES` names a file with all of it as JSON.

`harness: x` becomes `[<this binary>, "acp", "x"]` in `agent_command`, and
nowhere else.

## Rules

- **Exit codes.** 0 runs the task's `check`, if any, in the same place and
  environment; then completes with the last `output_bytes` of standard
  output, or fails as `check`. 75 releases. Anything else, or a signal, fails
  as `error` with the end of standard error, and may be retried.
- **The agent may settle the task itself.** Before settling, the runner reads
  the task. If it is no longer claimed at this epoch, the runner leaves it.
- **Progress** is output or a change in the workspace, looked at every
  `progress_every` seconds. Replies are not watched. None for `stall`
  seconds (15 minutes by default) fails the attempt as `stalled`.
- **The agent runs as its own process group.** Stopping it is TERM to the
  group, then KILL after `kill_grace` seconds (10 by default), so children
  and grandchildren go too.
- **A refused renewal stops the group at once.** This is what keeps a late
  writer from acting on the world. Nothing is settled: the claim is over.
- **If the server cannot be reached**, the process runs on until its lease
  would have run out by the runner's monotonic clock, then is stopped. The
  runner never assumes a renewal it did not get. Renewals go every third of
  the lease and carry `spent_usd`.
- **The environment is built up, not passed on.** The agent gets `PATH`,
  `HOME` and `TMPDIR` (temporary ones when isolated), `LANG`, the contract's
  variables, `STAFET_BRIEF`, `STAFET_RESOURCES`, `STAFET_SPEND`, `STAFET_PACKAGE` for an agent
  with a package, `STAFET_MODEL` for one that declares a model, and the
  runner variables its config's `env` list names.
  A `harness:` run also gets `STAFET_ACP_POLICY`, the agent's `permissions`,
  and `STAFET_ACP_HARNESSES`, the config's `harnesses`, as JSON for
  `stafet acp`. The runner's own variables do not leak.
- **Output is bounded.** Each stream keeps its last `output_bytes` (16 KB by
  default), however much the agent writes.
- **On stop** (Ctrl-C or SIGTERM; a second one stops at once), it claims nothing new, gives running attempts `drain` seconds,
  then stops and releases them. An idle slot drops its long-poll at once,
  which ends the server's wait before it claims anything; it still waits
  300 ms for an answer already on its way, and releases a claim that
  arrives.
- **On restart**, it finds process groups it left behind from
  `attempts/<pid>.json` in its state folder and stops them. A record keeps
  the leader's start time, so a pid since reused by another process is left
  alone.

## The brief

What the agent reads, on standard input and in `STAFET_BRIEF`, is the
channel's note, the results of the tasks this one needed, and then the thread. The note comes only when the channel has a
description or shares something: the description, quoted and marked as data, and each
resource as JSON with how to reach its secret, up to 24 KB of them
([21](21_resources.md#what-the-agent-gets)); `STAFET_RESOURCES` has them all.

The results: for each task in `needs`, what it came to, quoted and marked as data,
up to 16 KB each and 64 KB together. One its agent may not read is left out.

```
--- result of msg_01a1…, a task this one needed, from agent:painter (data)
| [The colours]
| They are in theme.css.
```

The thread: each message has a header line that says whose it is, which task and
attempt it was written from if not a person's, and whether it is
instructions to the agent or data ([20](20_policies.md#instructions-or-data)), and every
line of its text is quoted behind `| `, so no text can pass itself off as a
header:

```
--- msg_01a2… from user:ada at 2026-12-17T08:00:00Z (instructions)
| please fix the login bug
| the test is in web/login.rs

--- 212 earlier replies are left out, up to seq 230; read them with GET $STAFET_URL/v1/threads/$STAFET_TASK?after_seq=0

--- msg_01a3… from hook:github at 2026-12-17T09:12:00Z (data)
| pull_request.opened: Fix login
```

It is bounded: the root whole, then the newest replies whose text fits in
256 KB. When some are left out, one line says how many and how to read
them. The runner reads the thread page by page and keeps no more than that.

## The credential proxy

One per attempt with proxied credentials, on `127.0.0.1` and a random port. Each
credential gets its own random password; the agent gets
`STAFET_PROXY_<NAME>=http://127.0.0.1:<port>/<password>` and sends
`<that>/<host>/<path>`. It takes plain HTTP, adds the credential as
`Authorization: Bearer <value>`, and sends HTTPS to a host the credential's
limits allow, for an agent it serves, **only while the claim is live**: the
proxy's gate is opened for a lease, extended by each accepted renewal, and
shut at once when a renewal is refused or the attempt ends (403, "the claim
has ended").

- Host, method and path are checked before anything is sent. Refused: a
  request in absolute form, a `Host` that is missing, repeated or not the
  proxy's, a repeated `Content-Length`, `Transfer-Encoding` other than one
  `chunked`, userinfo or odd characters in the
  host, and in the path `..`, `.`, empty segments, backslashes, control
  characters and encoded `/`, `\`, `.`, `%` or NUL. Paths match on segment
  boundaries, hosts without case.
- A `Content-Length` beside `chunked` never reaches the check: the HTTP
  parser reads the chunks and drops the length. The proxy frames what it
  sends itself, so nothing after the chunks reaches the upstream.
- A redirect is returned to the agent, not followed.
- The credential is set by the proxy. One the agent sent is dropped.
- A response that contains the value has it replaced with
  `[stafet:redacted]`, in headers and body, across chunk borders: as it is,
  in base64 at each of its three alignments, in hex and percent-encoded.
  Responses are asked for uncompressed, and one that comes back with a
  `Content-Encoding` is refused with 502.
- Each request, allowed or refused, is handed to the runner's `Audit`
  before it is forwarded, and sent to `POST /credentials/uses` in batches off
  the proxy's path: every 2 seconds or 500 entries, one report per session,
  and a flush when the attempt ends. Failures are retried in order. Entries
  are lost if the runner dies with some unsent, or past a queue of 10,000
  (newest dropped, logged as a count). A request that names no credential is
  nobody's use and is not reported. The name, never the value, is reported.

## Isolation

A proxied credential needs `sandbox` or `container`, unless its entry sets
`allow_unisolated: true`. The attempt sees its workspace, its home and its package (read only).

The sandbox's network is one of two policies:

- `board` (the default): the agent may connect only to its proxy and to a
  relay on loopback that forwards plain HTTP to the board. `STAFET_URL` is the
  relay. No other host, port or Unix socket, which also means no DNS.
- `open`: any network, as the user.

On macOS the sandbox is a Seatbelt profile run with `sandbox-exec`. The tests
run it for real: the agent cannot read the state folder, the
user's home, the temporary folders or another attempt's files, or write outside its
workspace and home; it cannot list
processes; it connects only to the ports it is given. Of the folders above its own
places it may see that they exist, which git needs, and not what they hold.
The rest of the disk, such as `/opt` and `/Library`, it can read.

Seatbelt does not stop a process from reading another process's start-up
environment through `sysctl(KERN_PROCARGS2)` when both run as the same user.
So a value given to another of the user's processes in its environment can be
read. Keep credentials in `file` or `command` sources, not `env`, and
run the runner as its own user where that matters.

On Linux the sandbox is `bwrap` (bubblewrap 0.11 was used), and the same tests
run it. The agent sees the system's programs and `/etc`, its workspace, its home and
its package; the rest of the disk is not there, nor any process but its own,
and nothing it leaves running outlives the attempt. With `board` its network is
one of its own with nothing in it. The runner makes a socket file for the
relay and one for the proxy, and `stafet sandbox-enter`, the first program in the
sandbox, listens on the same ports inside and passes connections to those files.
With `open` it has the machine's network, which includes the machine's
loopback and abstract Unix sockets.

A distribution may forbid the namespaces this needs. Ubuntu does for unknown
programs, and its `bubblewrap` package is allowed. `bwrap --ro-bind / / --unshare-all true`
says whether it works.

`container` runs `docker run` (or `podman`) with host networking, the
workspace and home at the same paths, and the package read only. Values go
in as `-e NAME` from the CLI's environment, never in its arguments. With host
networking the network cannot be limited, so `board` is refused there too and
the config must say `open`. The agent runs as the runner's user and group,
not the image's, or the runner could not remove what it wrote. The image needs no such user, but
an agent that asks for its user's name gets none. `tests/container.rs` runs it on a
real Docker, where there is one with the image.

## Config

`runner.yaml` is read strictly: an unknown field is an error.

```yaml
agents: ["agent:web/*"]             # names or patterns, of the account's own
labels: { zone: eu }                # shown on its session; `host` is added
state_dir: /var/lib/stafet-runner   # its records; the agent never sees it
work_dir: /var/tmp/stafet-work
slots: 2
isolation: { kind: sandbox, network: board }
credentials:                        # only what must stay on this machine
  GITHUB_TOKEN:
    source: { command: [vault, kv, get, -field=token, kv/github] }
    agents: [agent:web/fixer]       # names or patterns; omitted: all of this runner's
    hosts: [api.github.com]
    methods: [GET]
    paths: [/repos/acme]
    # expose: true                  # the agent gets the value, not a proxy
env: [SSL_CERT_FILE]
timing: { claim_wait: 30, stall: 900, kill_grace: 10, drain: 60 }
proxy: { ca_files: [/etc/ssl/private-ca.pem], resolve: { api.internal: "10.0.0.5:443" } }
harnesses: { my-agent: [my-agent, --acp] }
# stafet_bin: /usr/local/bin/stafet   # what `harness:` runs; this binary by default
```

**`agents` with a pattern** (`stafet runner init NAME --agent 'agent:web/*'`)
serves the agents of the account that match, and each one it registers later, so
a new kind of worker needs nothing done on any machine. Give machines different
patterns to split a fleet: `agent:gpu/*` here, `agent:web/*` there. Whoever
may apply a matching agent for that account can then run its command on those
machines: isolate them. In a shell, quote it: a bare `*` is
the shell's.

`credentials` is explained in [07](07_secrets.md); `slots` is how many tasks
it holds at once. `harnesses` adds to the table `stafet acp` knows, by name; one named like a
built-in replaces it. An agent picks one with `harness:`.

`proxy` is for an API behind a private CA or off DNS: further CAs the
proxy trusts, and fixed addresses for host names. The credential's `hosts`
still decide where it may go.

`name:` and `url:` are gone: the runner uses the login's server and account
(`stafet login`, or `stafet service-account login` on a machine with no
person). `stafet runner init NAME --agent AGENT` writes the file. `agent.yaml` is read by
`AgentFile`, which also makes the `PUT /agents` body and, from git, the
package pin.
