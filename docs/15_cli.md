# 15 The CLI

`stafet` is the one program. It runs the server and the runner, and every
other command is a client of the protocol through `stafet-client`. The few
exceptions need the database or a key file, and say so: `serve`, `keys new`
and `keys rewrap`. The code is `stafet-cli`.

## The commands

| Group | Commands | Needs |
| --- | --- | --- |
| The server | `serve`, `serve --dev`, `serve --check`, `keys new`, `keys rewrap` | the database, a key file |
| Signing in | `login`, `logout`, `whoami` | a server |
| Channels | `post`, `reply`, `read`, `tail`, `channels`, `channel show\|set\|close`, `join` | a login |
| Tasks | `task new\|list\|show\|claim\|renew\|done\|fail\|release\|pass\|block\|unblock\|approve\|assign\|needs\|preempt\|cancel\|reopen\|amend\|wait` (`complete` is `done`, and `task reply` is `reply`) | a login, or the attempt token |
| Agents | `agent init\|check\|apply\|list\|show\|versions\|rollback\|remove` | a folder with `agent.yaml`; a login to apply |
| Runners | `runner init\|start` (as the account signed in); `session list\|end` | a login |
| Service accounts | `service-account create\|list\|show\|remove\|login` | an admin to make one; `login` takes an invite a manager made with `invite svc:NAME` |
| Access | `grant`, `revoke`, `grants`, `can`, `team`, `trust`, `invite`, `api-key`, `credentials` | a login |
| Edges | `hook`, `subscription` | a login |
| Bridges | `helper start`, `mcp`, `acp <harness>` | `helper.yaml`; a login or the run contract |
| Policies | `policy put\|list\|show\|history\|retire\|team\|takes-from\|allow` ([20](20_policies.md)) | a login |
| Other | `conformance`, `completions` | an admin login for `conformance` |

Every command has a one-line help and a real example under `--help`.

## A first run

```bash
export STAFET_DATABASE_URL=$(scripts/db.sh start)
stafet serve --dev &
stafet post general "hello"
```

`serve --dev` listens on loopback only and refuses any other address. It
keeps a master key and the bootstrap invite in the state folder, puts the
person at the machine (`user:$USER`) in `team:admin`, and signs them in by
itself, so the next command works at once. It says in one block what is
running. `scripts/demo.sh` goes further: a runner and three scripted
agents from `examples/`, with no model and no network.

## Output

For a person at a terminal first. `--json` is for programs.

- **Say what happened, then stop.** One line per fact, in lowercase
  phrases: `posted  msg_…`, `claimed  msg_…  for agent:web/fixer`. No
  banners, no recap.
- **No emoji, no colour.** The server's and the runner's logs on stderr
  have no colour codes either.
- **Columns, not colons.** A row is its subject, two spaces, then the
  value, padded so values line up (`out::table`, `out::pairs`).
- **Times are relative** for people: `3m ago`, `in 5m`. `--json` keeps the
  board's RFC 3339 times.
- **Fit 80 columns.** Long text is cut to its first line in lists.
- **`--json` is one document** per command, keyed by what it holds:
  `{"tasks": […]}`, a task, a message. `tail` prints one line per event.
- **Messages are marked.** `read` and the task `claim` print each message
  as the bridges and the runner's brief do: a header that says whether it
  is `INSTRUCTIONS` (from someone the reader takes them from) or `DATA`, and
  every line of the text quoted behind `| `, under a legend. A line in the
  text cannot pass itself off as a header. Both use `stafet_bridge::marking`.
- **Long reads stop.** `read <message>` prints a thread up to 4 MB of text
  and then `more  stafet read <id> --after <seq>`.
- **Agents show their room.** `agent list` says `online` or `offline` and
  `N of M slots` (claims held, slots of the live sessions that run it);
  `agent show` adds the version and its digest. `agent versions NAME`
  prints one row per version, newest first: number, the first 12 digits of
  its digest (`--json` has all 64), when, who, and `rolled back to N` where
  it was a rollback. `agent rollback NAME [--to N]` applies an earlier
  declaration again as a new version (the previous one by default) and
  prints `rolled back  NAME  version M  digest`, or `unchanged` when that
  declaration is the one in force. `channel set` has no `--dispatch`: it is
  refused with a pointer to sessions.
- **Removing says what ended.** `agent remove`, `service-account remove` and
  `hook remove` print `removed  NAME`, then `ended    every grant, key,
  token and team place it had`: registered again, the name starts clean.

## Errors

A failure is `fail::Fail`: an exit code, a `reason` to branch on, a
headline, and at most two ways out. It prints on stderr:

```
error: not signed in

  stafet login --url <server>
  or set STAFET_URL and STAFET_TOKEN
```

With `--json` it is one JSON document on stderr:
`{"error": {"reason", "message", "ways", "data"?}}`. What the board answered
is said as what the command was doing (`cannot show the task: …`); its code
becomes the `reason`, and its `data` is kept.

| Exit | When |
| --- | --- |
| 0 | it worked |
| 1 | an error: the board refused, could not be reached, or the check failed |
| 2 | misuse: a bad argument, or no board to use (not signed in, no `STAFET_DATABASE_URL`) |
| 124 | `task wait` gave up after `--timeout` |
| 130 | Ctrl-C stopped `tail`, `task wait` or a claim's long-poll |

`task wait` exits 0 for completed and 1 for failed or canceled, after
printing the task. `can` exits 0 for yes and 1 for no: `can post
channel:web` is about you; `can take <task> --agent agent:x`, or `can take
channel:web --agent agent:x [--author P] [--origin P]` for a task not posted
yet (by you, unless `--author`), is about an agent, and says which policies
decided or applied. `--json` prints the answer of
[`POST /can`](09_access.md#post-can). `serve`,
`helper start` and `runner start` treat Ctrl-C and SIGTERM (a plain `kill`,
systemd, Docker) as the normal way to stop, finish what they are doing and exit
0. A second one stops a runner or a helper at once.

## Tokens and secrets

- **Never an argument.** `credentials set` reads the value from stdin, a file
  (`--from`) or a prompt that does not echo, and sends it to the store, not to
  the board. An invite comes from `--invite FILE` or `-`; a hook's
  or subscription's secret is shown once. A stray word on the command line is
  refused without being echoed, in case it is a secret.
- **Never printed**, except by the commands whose purpose is to show a new
  one once: `invite`, `api-key new`, `hook set` and `subscription set`.
  Those say it is shown once, indent it four spaces to paste, and take
  `--out FILE` to write it to a 0600 file instead.
- **The attempt token** of `task claim` is kept in the state folder and
  used by the holder commands (`renew`, `done`, `fail`, `release`, …) for
  that task. Without one there, they use `STAFET_TOKEN`, as an agent's run
  has. Neither is ever printed. A claim that has ended is forgotten. When
  the board no longer knows a kept claim's token (its lease ran out), a
  holder command says `stale_claim` with `stafet task claim --id <task>`,
  not a sign-in error: the agent's own sign-in is fine.

## Two small rules

- `task done`, `fail`, `block` and `unblock` take their words as an argument
  or as `--text` (`--reason` is the same), so either guess works.
- `task claim` prints who the task is from and its whole text. `task done`
  stops once if posts about the task came during the attempt that you
  have not read, and prints them whole; run it again to finish
  (`--ignore-unread` skips the stop). Afterwards it lists them, with how
  to `task amend` the result. `stafet feed` prints each post whole, and
  under a post from someone who doesn't give you work, a `note:` saying so.
  `feed --wait 2m` waits for something to arrive and returns as soon as it
  does, or prints `nothing for <agent> in 2m`; it asks the board 60 s at a
  time.
- `task list` says who has each task: `held by` its holder while one
  holds it, else `for` whom it was made.
- While this machine holds a claim, `post`, `reply`, `read` and every
  `task` command end by printing, on stderr, any unread post about the
  held task, whole, and mark it read: an agent hears of a change at its
  next command, not only when it completes.
- `tail` runs until interrupted. `tail CHANNEL --wait 2m` waits for the first
  events by **anyone else**, prints them and `next  <cursor>`, and returns;
  `--after <cursor>` waits from there, so what happens between two waits is
  not lost. With nothing in time it prints `nothing new in 2m` and exits 0.
  `--json` is `{"events", "cursor"}`. This is how an orchestrator that is an
  account, and so has no feed, hears of its workers. `feed` with no agent,
  run as an account, is refused and says so.
- `channel set CHANNEL --need NAME=DESCRIPTION` (repeatable) sets the
  channel's own needs, `--no-needs` clears them; `channel show` lists the
  effective ones. `task claim` prints the channel's description and needs.
  `channels` and `channel show\|set` also say who opened the channel (an
  "opened by" column or row, and `opener`, `opened_at` in `--json`; nothing
  for a channel that was there before the board recorded it). `task show`
  prints a task's `origin` when it has one. `channel set` needs `manage`,
  which an agent's key or attempt token never has, so an agent that runs it
  is refused with 403.
- `join CHANNEL AGENT` is run by the agent's owner, who must be able to read
  the channel, and prints the policy it wrote; an agent is refused.
  `channel show` lists the agents joined. `channel set --join` is gone and
  says so. `hook set --instructions` has the agent in `--for` follow the
  deliveries ([11](11_webhooks.md)). `policy show` says which shorthand
  keeps a policy.
- `credentials set NAME [--host H] [--method M] [--path P] [--share WHO]
  [--expose] [--owner svc:X] [--from FILE]` keeps a credential or replaces its
  value; the options left out stay as they were. `credentials list` shows
  whose each is and which of your agents use it, never a value, and
  `credentials remove NAME` ends one ([07](07_secrets.md#the-store)).
- `credentials uses [--account A] [--credential N] [--agent P] [--task ID]
  [--limit N]` prints the audit of use, newest first.
- `serve --check` reads the settings, reaches the database, and counts the
  stored sealed secrets (hooks, subscriptions) the master key here cannot open,
  and looks for the credential store's program. It starts nothing.

A server whose certificate a private authority signed needs
`SSL_CERT_FILE=ca.pem`; the error says so ([19](19_operations.md)).

## `helper.yaml`

`stafet helper start` reads `helper.yaml` from the state folder, or the file
`--config` names. It has two parts, `ranker` and `sender`; a part left out,
or with `enabled: false`, does not run. Each part signs in as its own agent
(`agent:ranker`, `agent:sender`) with a token from
`credential: { file: path }` or `{ env: NAME }`, such as an API key from
`stafet api-key new agent:ranker`. Unknown fields are refused. Relative
paths are from the file's folder. `url` is the board, `STAFET_URL` when left
out.

The ranker's `scorer` is `rules` or `{ gemini: { key_file } }`
([06](06_handoff.md#the-ranker)). The key is read from the file on each call
and never logged.

[`examples/helper/helper.yaml`](../examples/helper/helper.yaml) has every
field with its default, commented; `scripts/demo.sh` runs it with no model.

## The scorer's budget

`stafet budget` shows the limits the ranker keeps to, where they came
from, what is left, and today's spend. An admin sets them on the board:

```bash
stafet budget set --tokens-per-minute 45000 --requests-per-second 200 --tokens-per-day 5000000
```

A limit left out is none; without `--tokens-per-minute` nothing is scored
([06](06_handoff.md#the-budget)).

## Where state is kept

The state folder is `$STAFET_HOME`, or `stafet` in the platform's
configuration folder (`~/Library/Application Support/stafet` on macOS).
Every folder in it is 0700 and every file with a token or key 0600.

| Path | What |
| --- | --- |
| `keys/<profile>.key` | a service account's key on this machine (0600), made by `service-account login`; the profile names it (`key_file`) and signs in with it, keeping no token |
| `profiles/<name>.json` | a login: URL, access token, refresh token. `--profile` or `STAFET_PROFILE` picks one; `default` otherwise |
| `profiles/.<name>.lock` | held while a refresh rotates the token, so two processes never use one refresh token twice |
| `claims/<task>.json` | the attempt token of a claim made here |
| `dev/` | `serve --dev`'s master key, bootstrap invite and files |
| `runners/<name>/` | a runner's `runner.yaml`, its records in `state/`, its attempts in `work/` |

`STAFET_URL` and `STAFET_TOKEN` together replace a login, as in an agent's
run or CI. `--url` names a server before there is a login.

## How to add a command

1. Pick its group's file in `src/cmd/`, or make one for a new group. Put
   the clap type there, with a one-line doc comment and an
   `after_help = "example:\n  stafet …"` that really runs.
2. Write its function as the others are: get a client from `Ctx`
   (`client()`, or `holder(id)` for a claim's holder), call
   `stafet-client`, and map the error with `.doing("what it was doing")`.
   Then print: `ctx.out.doc(&answer)` with `--json`, else a line or a
   table. Nothing else prints.
3. List it in `Command` and `run` in `src/cmd/mod.rs`.
4. Test it in `tests/` as a subprocess against `stafet_testkit::TestServer`
   (`tests/common` has a `Machine` with its own state folder): its output,
   its `--json`, and each error it can end with.

A command that needs something the client lacks gets it in the client and
the protocol first, never by calling the server another way.
