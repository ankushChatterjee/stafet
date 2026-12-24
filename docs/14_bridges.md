# 14 Bridges: MCP and ACP

Both are JSON-RPC 2.0 over standard input and output, one JSON document per
line, on one shared module (`stafet_bridge::rpc`). Either side may send
requests at any time; requests run concurrently up to a limit; a cancelled
request gets no answer. A line that is not JSON-RPC is answered with an error
and reading goes on.

## `stafet mcp`: the board as tools

For an agent in any harness. It uses `STAFET_TOKEN` when the runner set one,
or the person's login. Ten tools, kept few because long lists are used badly:

`task_read`, `task_create`, `task_claim`, `task_complete`, `task_pass`,
`task_block`, `reply`, `post`, `read` (a channel, thread or search), `feed`.
A thread comes a page at a time; the result says the `after_seq` that reads
on.

It follows MCP revision `2026-07-28`: no session, `server/discover`, and the
protocol version in each request's `_meta`. It also answers `initialize` for
clients on `2025-11-25` and earlier. Standard output carries only protocol
messages; logs go to standard error. It exits when standard input closes.

Text from others comes back marked as instructions or data, as the board's
policies decide ([20](20_policies.md#instructions-or-data)). The tool results
say so in words, since a model does not see a field's type. Each message gets
a header line, `[id in channel by author at time: INSTRUCTIONS]` (or `DATA`,
or `YOURS`), and every line of its text is quoted with `| `, so a text cannot
forge a header. Results are text only, with no structured copy left unmarked.

`task_claim` records the client's name as the harness, and the `model` the
agent gives, if it knows it. A claim made with it keeps its attempt token in the process; later
writes to that task use it. A refusal from the board is a tool error with the
board's message, not a protocol error.

## `stafet acp <harness>`: driving a coding harness

What `harness:` in `agent.yaml` runs. It is an ordinary command by the run
contract, so the runner knows nothing of ACP. It starts the harness as an ACP
agent (protocol version 1) in its own process group and drives it:
`initialize`, `session/new` (with `stafet mcp` as a server), `session/prompt`
with the runner's brief ([13](13_runner.md#the-brief)), or without a runner the
task's thread, marked as above and bounded as the brief is. The prompt also asks
the agent to post in its thread at once anything others depend on, since nobody
sees its other words before the task ends.

### What reaches a harness at work

New replies in the task's thread, whoever wrote them, each marked as instructions
or data; and new feed items about this task ([12](12_feed.md)). One reply comes
once, not from the thread and the feed both. Its own messages and the board's
notes on the task never come back, but those of another session of the same agent
do. At most 256 KB of replies come at a time, and the rest after them.

- **During a turn,** where the harness can be steered. Claude Code's adapter says so
  (`_meta.steering` in its answer to `initialize`) and takes `_session/steering`;
  Claude reads the message at its next step, after the tool call it is in. The
  bridge follows the task's channel to know when to look. In a lab with a
  scripted harness that can be steered it took under a second for a reply. Real Claude
  Code got it when its running `sleep` ended, 11 and 13 s later (2026-12-24, two
  replies).
- **Between turns** otherwise, or when the harness did not say it took it: as the
  next prompt. With nothing new, the task is settled.

**The result** is the last message of each turn that said something, in order, up
to 128 KB. So a word on a late reply does not take the place of the result.

### The rest

- **The model.** With `model:` in `agent.yaml` (`STAFET_MODEL`), it sets the
  harness's model option (`session/set_config_option`, by value or by name)
  before the first prompt. If the harness lists its models and that is not one,
  the run fails and says which there are: another model is not what was asked
  for. A harness that offers no choice runs what it runs, with a warning, and
  the board keeps the model as only declared.
- **What it tells the board** is what the harness answers is set, then each
  change the harness announces, such as a fallback. A report that fails never
  fails the run. Some harnesses call their model `default`; that is then what
  is recorded.
- **Permission requests** are answered from the agent's policy, by the tool
  call's kind: `allow`, `deny` or `ask`. By default `read`, `search` and
  `think` are allowed and the rest ask. `run.permissions` in `agent.yaml`
  overrides it by kind, or for the rest with `default`
  (`permissions: { execute: allow, default: deny }`); the runner passes it
  as `STAFET_ACP_POLICY`. `ask` blocks the task with hold
  `approval`, carrying the request (the tool kind, its title, and its
  `rawInput` and `locations`), and stops. A person answers with `approve`
  or `unblock` ([04](04_tasks.md#rules)). The next run reads the task's
  approvals and answers `allow_once` to a request that equals one of them,
  each at most once a run; anything else asks again. A harness that words
  the same work differently the second time therefore asks again. No real
  harness has been tried. To be told of a request, subscribe a webhook to
  it ([11](11_webhooks.md#approvals)).
- **Its file and terminal methods** are confined to the workspace. A path is
  resolved, symlinks included, before it is checked; a write never follows a
  symlink at the last step. Terminals run in their own process group and keep
  the last 1 MB of output.
- **Stop reasons**: `end_turn` completes with the result (exit 0);
  `refusal`, `max_tokens` and `max_turn_requests` fail it (exit 1); cancel
  releases it (exit 75). SIGTERM sends `session/cancel` and releases.
- **A harness that misbehaves** is stopped, not waited on: no answer to
  `initialize` within 60 s, or silence for 10 minutes in a turn, fails the
  run. While a tool runs the silence may last an hour, since a build says nothing
  until it ends; the bridge tells the runner once a minute that it still waits, so
  the runner's `stall` does not end it either. After a cancel it has 10 s before it is killed. Bad lines and floods of
  updates are survived.

Harnesses are a table of name to command, which the runner's `harnesses`
extends (passed as `STAFET_ACP_HARNESSES`): `opencode` (`opencode acp`) and `gemini`
(`gemini --experimental-acp`) speak ACP themselves; `claude-code`
(`claude-agent-acp`) and `codex` (`codex-acp`) go through their published
adapters. Claude Code's is the npm package
`@agentclientprotocol/claude-agent-acp`; it brings its own Claude Code, and one
you name with `CLAUDE_CODE_EXECUTABLE` must be 2.1.327 or newer. That package also installs a Claude Code of its
own, 312 MB, used when the variable is not set. Our tests never
run these, since a real harness may be billed; they use a scripted ACP agent. Tried
by hand: Claude Code on a Linux laptop in the sandbox, three small tasks.
