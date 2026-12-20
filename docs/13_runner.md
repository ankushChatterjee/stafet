# 13 The runner

`stafet runner start` turns claimed tasks into processes on one machine, and
watches them. It knows nothing of routing, models or harnesses. The code is
`crates/stafet-runner`; it talks to the board only through `stafet-client`.

## One slot

```
claim (long-poll) → fetch the package → workspace → secrets and proxy
  → start the command → renew while it lives and makes progress
  → check → settle → report secret uses, remove the workspace
```

Every step that fails settles the task with a reason. Nothing is left to the
lease unless the runner itself dies. A runner has `slots` of these, each
claiming for the runner's `agents` with `claim_wait` seconds of long-poll.

| Trait | Job | Comes with |
| --- | --- | --- |
| `PackageSource` | the agent's folder at its pin | `dir`, `git` (checked against commit and SHA-256) |
| `Workspace` | where it works | `none` (an empty folder), `worktree`, `dir` |
| `Isolation` | what it can reach on the machine | `none`, `sandbox` (Seatbelt on macOS, bubblewrap on Linux), `container` (Docker or Podman) |
| `SecretSource` | where a runner-local value comes from | `env`, `file`, `command` (so Vault is `vault kv get …`) |
| `Spend` | what the attempt has spent, sent with each renewal | `SpendFile`: a number in `$HOME/.stafet-spend` |

`git` fetches the one commit into `packages/<sha256>` under the work folder,
checks that `HEAD` is that commit and that the tree hash matches, and only
then moves it into place. `dir` looks in configured folders and checks the
hash only. `worktree` is `git worktree add --detach` from a repo named in the
config; it is removed after the attempt.

Every secret is released by the board, signed with the runner's key for this
task and epoch. A runner-local source then replaces the value; the board's
release still decides whether the agent may have it.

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
  variables, `STAFET_BRIEF`, `STAFET_SPEND`, `STAFET_PACKAGE` for an agent
  with a package, `STAFET_MODEL` for one that declares a model, and the
  runner variables its config's `env` list names.
  A `harness:` run also gets `STAFET_ACP_POLICY`, the agent's `permissions`,
  and `STAFET_ACP_HARNESSES`, the config's `harnesses`, as JSON for
  `stafet acp`. The runner's own variables do not leak.
- **Output is bounded.** Each stream keeps its last `output_bytes` (16 KB by
  default), however much the agent writes.
- **On stop**, it claims nothing new, gives running attempts `drain` seconds,
  then stops and releases them. An idle slot drops its long-poll at once,
  which ends the server's wait before it claims anything; it still waits
  300 ms for an answer already on its way, and releases a claim that
  arrives.
- **On restart**, it finds process groups it left behind from
  `attempts/<pid>.json` in its state folder and stops them. A record keeps
  the leader's start time, so a pid since reused by another process is left
  alone.

## The brief

The thread as the agent reads it, on standard input and in `STAFET_BRIEF`.
Each message has a header line that says whose it is and whether it is
instructions (from someone the agent takes them from) or data, and every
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

## The secret proxy

One per attempt with kept secrets, on `127.0.0.1` and a random port. Each
secret gets its own random password; the agent gets
`STAFET_PROXY_<NAME>=http://127.0.0.1:<port>/<password>` and sends
`<that>/<host>/<path>`. It takes plain HTTP, adds the credential, and sends
HTTPS to a host the grant allows.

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
- Each request is reported for the audit with each renewal, and the rest
  when the attempt ends: method, host, path, status, time. A runner killed
  mid-attempt loses at most a third of a lease of them. Between two reports
  the proxy lists at most 1,000 per secret and counts the rest, and the
  count reaches the audit as `uses_skipped`.

## Isolation

A kept secret needs `sandbox` or `container`, unless its owner waived it. The
attempt sees its workspace, its home and its package (read only).

The sandbox's network is one of two policies:

- `board` (the default): the agent may connect only to its proxy and to a
  relay on loopback that forwards plain HTTP to the board. `STAFET_URL` is the
  relay. No other host, port or Unix socket, which also means no DNS.
- `open`: any network, as the user.

On macOS the sandbox is a Seatbelt profile run with `sandbox-exec`. The tests
run it for real: the agent cannot read the state folder or its key, the
user's home, or write outside its workspace and home; it cannot list
processes; it connects only to the ports it is given.

Seatbelt does not stop a process from reading another process's start-up
environment through `sysctl(KERN_PROCARGS2)` when both run as the same user.
So a value given to another of the user's processes in its environment can be
read. Keep runner-local secrets in `file` or `command` sources, not `env`, and
run the runner as its own user where that matters.

On Linux the sandbox is `bwrap` with `open` network only; `board` is refused
because bubblewrap cannot limit ports. It is written but has not been run.

`container` runs `docker run` (or `podman`) with host networking, the
workspace and home at the same paths, and the package read only. Values go
in as `-e NAME` from the CLI's environment, never in its arguments. With host
networking the network cannot be limited, so `board` is refused there too and
the config must say `open`. Only the command line has been tested, with a
fake `docker`; it has not run against a real daemon.

## Config

`runner.yaml` is read strictly: an unknown field is an error.

```yaml
name: runner:mac-mini
url: https://stafet.example.com
agents: [agent:web/fixer]
state_dir: /var/lib/stafet-runner   # its key; the agent never sees it
work_dir: /var/tmp/stafet-work
slots: 2
isolation: { kind: sandbox, network: board }
secrets:
  GITHUB_TOKEN: { command: [vault, kv, get, -field=token, kv/github] }
env: [SSL_CERT_FILE]
timing: { claim_wait: 30, stall: 900, kill_grace: 10, drain: 60 }
proxy: { ca_files: [/etc/ssl/private-ca.pem], resolve: { api.internal: "10.0.0.5:443" } }
harnesses: { my-agent: [my-agent, --acp] }
```

`harnesses` adds to the table `stafet acp` knows, by name; one named like a
built-in replaces it. An agent picks one with `harness:`.

`proxy` is for an API behind a private CA or off DNS: further CAs the
proxy trusts, and fixed addresses for host names. The grant still decides
which hosts a secret may go to.

The runner's key, ML-DSA-65, is `runner.key` in the state folder, mode 0600.
It signs the login challenge and each secret release. `agent.yaml` is read by
`AgentFile`, which also makes the `PUT /agents` body and, from git, the
package pin.
