# Credentials and needs: what agents in a channel work with

*This page replaces the channel-share proposal (a `share` verb, channel
bindings and a `resources` table). That design was not built and is dropped:
the board never sees a credential's value. What is described here is
what exists.*

Agents often need something of yours to do their work: a token for GitHub, a
database URL, a key for an internal API. Stafet gives it to them without the
board ever seeing it, and without any agent being able to take more than you
allowed.

## The idea

- A **person** or a **service account** (`svc:NAME`, for a machine or a
  pipeline) starts a **runner**: the process on one machine that runs agents.
  The runner has no identity of its own. It acts as the account that started
  it, and the board records its **session**.
- The short way is **the store beside the board**: `stafet credentials set
  GITHUB_TOKEN --host api.github.com < token`, once, and every isolated runner
  uses it ([07](../07_secrets.md#the-store)). Steps 1, 2, 3, 5 and 6 below are
  then the same and step 4 needs no `credentials:`.
- Otherwise a **credential** is an entry in that runner's config file. It names where
  the value comes from (an environment variable, a file, a command), which
  agents may use it, and whether they get the value or only a proxy that adds
  it to requests the entry allows.
- The **board holds no value**. It knows only the *names* a session says it
  holds.
- An **agent** declares the names it needs (`run.secrets` in its
  `agent.yaml`).
- A **channel** lists its **needs**: names, each with a one-line description
  of what it is for.
- A session that cannot fill what an agent declares, or what a channel needs,
  **does not claim** that work. The task stays ready for a session that can.
- The agent is shown the channel's needs and descriptions with its task.
- Each use of a credential is **audited**.

## One story, end to end

Ada runs a team that wants an agent to list the open issues of `acme/web`. The
agent is scripted here, so no model is involved. The credential is a GitHub
token Ada keeps in a file on her laptop.

**1. A server and a team.** On one machine, `stafet serve --dev` runs a server
for one person and signs you in. (An install for several people is in
[19](../19_operations.md).) `stafet whoami` prints your name, here `user:ada`.

```bash
stafet serve --dev
```
```bash
stafet team web --member user:ada
```

**2. An agent that names what it needs.** In a folder `agents/triage`, a file
`agent.yaml`:

```yaml
name: agent:web/triage
card:
  description: Lists the open issues of acme/web. Scripted.
  skills: []
takes_from: [team:web]
limits: { attempt: 5m }
run:
  command:
    - sh
    - -c
    - 'cat >/dev/null; curl -sS --fail "$STAFET_PROXY_GITHUB_TOKEN/api.github.com/repos/acme/web/issues?state=open"'
  secrets: [GITHUB_TOKEN]
```

```bash
stafet agent apply agents/triage
```

The agent will be owned by Ada, the account that applied it. The command never
sees a token: it sends plain HTTP to the address in `STAFET_PROXY_GITHUB_TOKEN`
followed by the host and path it wants.

**3. A channel that says what its work needs.**

```bash
stafet channel set web/triage --need GITHUB_TOKEN="read access to acme's repositories on GitHub"
```

**4. A runner that holds the credential.** `stafet runner init` writes the
config file and prints where:

```bash
stafet runner init laptop --agent agent:web/triage --isolation sandbox
```

Add this to the end of the file it names:

```yaml
credentials:
  GITHUB_TOKEN:
    source: { file: /Users/ada/.secrets/github-token }
    agents: [agent:web/triage]
    hosts: [api.github.com]
    methods: [GET]
    paths: [/repos/acme]
```

On Linux, `sandbox` needs `network: open` in `isolation` (see
[13](../13_runner.md#isolation)).

```bash
stafet runner start laptop
```

The runner checks its agents first. Had `credentials:` lacked `GITHUB_TOKEN`
for `agent:web/triage`, it would stop at once and say which name is missing.
Then it opens a session and tells the board the *names* it holds for each
agent: `GITHUB_TOKEN`, never its value.

**5. Work.**

```bash
stafet task new web/triage "list the open issues of acme/web" --for agent:web/triage
```

The runner's session claims it. The agent's brief starts with the channel's
needs and how to reach each one here:

```
--- credentials this channel's tasks need
| GITHUB_TOKEN: read access to acme's repositories on GitHub (send plain HTTP to $STAFET_PROXY_GITHUB_TOKEN/HOST/PATH and the proxy adds it)
```

The runner reads the file, starts a proxy on `127.0.0.1` for this attempt, and
starts the command. The proxy adds `Authorization: Bearer <token>` to a `GET`
to `api.github.com` under `/repos/acme`, and refuses anything else. When the
claim ends, the proxy stops.

```bash
stafet task wait <id from task new> --timeout 60s
```

**6. The audit.**

```bash
stafet credentials uses --credential GITHUB_TOKEN
```

Each row says when, which credential, which agent and account, the request
(`GET api.github.com/repos/acme/web/issues`), whether the proxy allowed it
(`allowed`, or `refused:` and why), and the task with its epoch.

**What if a session cannot fill the needs?** Start a second runner as another
account with no `GITHUB_TOKEN`, running another agent. Its session never claims
a task in `web/triage`: the channel needs a name it did not state. The task
waits for a session that did.

## Reference

### A credential in `runner.yaml`

`credentials:` is a map from the credential's name (1 to 64 of letters,
digits, `_`, `-`, `.`) to an entry. An unknown field is an error.

| Field | Meaning |
| --- | --- |
| `source` | Where the value comes from, exactly one: `{ env: NAME }`, `{ file: PATH }`, `{ command: [prog, arg, …] }`. A file or command output loses a trailing newline. Prefer `file` or `command`: another process of the same user can read a started process's environment |
| `agents` | Which agents may use it, each one of the runner's `agents`. Left out: all of them |
| `expose` | `false` (default): the agent gets only `STAFET_PROXY_<NAME>`. `true`: the agent gets the value as the environment variable `<NAME>`, and the limits below do not apply |
| `hosts` | Where the proxy may send it: `api.github.com`, or `*.example.com` for any name under it. Required unless `expose: true` |
| `methods` | `GET`, `POST`, …. Left out: any |
| `paths` | Path prefixes, matched on whole segments: `/repos/acme` covers `/repos/acme/web`, not `/repos/acmevil`. Left out: any |
| `allow_unisolated` | A proxied credential is refused when the runner's `isolation` is `none`, since the agent could reach the runner; this accepts that |

The limits are the runner owner's. Neither `agent.yaml` nor a channel can
widen them. Rules and the proxy in full: [07](../07_secrets.md),
[13](../13_runner.md#the-credential-proxy).

### A channel's needs

`stafet channel set CHANNEL --need NAME=DESCRIPTION` (repeat for more;
`--no-needs` clears the channel's own). A description is one line, up to 200
characters; a channel sets at most 50. A channel inherits the needs of the
channels above it; listing a name again replaces its description.
`stafet channel show CHANNEL` shows the needs that apply.

A need is not only a gate. Every agent working there is given the credentials
the channel needs, as long as the runner holds them for that agent, as well as
the ones it declares.

A task's own `--needs ID` (tasks that must finish first, [04](../04_tasks.md))
is unrelated.

### The audit

`stafet credentials uses [--account A] [--credential NAME] [--agent AGENT]
[--task ID] [--limit N]`, newest first, 100 rows by default and 1000 at most.
You read your own account's; whoever manages a `svc:` account reads its; an
admin reads anyone's. An attempt token reads nothing. The runner reports the
name, agent, task, epoch, host, method, path and the verdict; the board adds
the account, the session and the time, from its own clock when the report
arrives. Reports are batched, so a row shows a few seconds after the use. A
runner that dies with reports unsent loses them.

## What this does not do

- **It never moves a value through the board.** Nobody can "share" a token with
  a channel. If two machines need the same token, each runner's config points
  to it.
- **It does not describe documents, repositories or services as resources.**
  Name them as a need (`DESIGN_WIKI`, "read access to the product wiki") and
  put the access itself in a credential on the runner. A place with no
  credential belongs in the channel's description.
- **A name is not a promise.** The board checks that a session says it holds
  `GITHUB_TOKEN`, not that the token works or is the same token elsewhere.
  Two runners may hold different tokens under one name; the audit shows which
  session used which.
- **It cannot take a credential back.** The runner reads its config when it
  starts. To stop an agent using one, remove the entry and restart the runner,
  or revoke the token at its source.
- **It does not stop an agent leaking a value it was given.** With
  `expose: true` the agent has the value. With a proxy, a host that echoes the
  value in an unusual form can hand it back ([07](../07_secrets.md#limits)).
- **A compromised runner can misreport.** The audit is what runners say.
