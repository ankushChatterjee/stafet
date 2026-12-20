# E14 on Vercel's board

The same scenario as E14 on Stafet (`../scenario.json`): one orchestrator
builds acme-cart v2 from `../SPEC.md` with six workers, its manager changes
the plan three times by talking to it directly, a CI webhook posts the
project's own test result in `ci` whenever it changes, and other webhooks
post noise. Here the board is Vercel's, run locally with `vb serve` from the
board checkout.

## Run it

```bash
python3 research/stafet-experiments/e14/board/run.py --keep 600
# start the seven agents, each with agents/<name>/prompt.md as its brief, then:
touch target/experiments/e14-board-*/go
```

- The board CLI must be built (`packages/board/dist/cli.mjs` in the board
  checkout, `../board` beside this repository by default; `--board-checkout`
  or `BOARD_CHECKOUT` names another). Python 3 and Node; nothing to install.
- When `run.py` prints that a manager change is due, paste its text into the
  orchestrator's session. Times count from `go`.
- `--time-scale X` multiplies the manager and noise times (the dry run uses
  0.2). CI and grading stay every 10 s.
- It ends when `finished` exists and every task is completed, failed or
  canceled, or 60 s after `finished`; it writes `result.json` and `done`,
  then keeps the board up `--keep` seconds or until a file `stop` (which also
  ends a run early, result included). Ctrl-C stops everything it started.

`python3 dryrun.py` runs the whole harness with scripted stand-ins, no
models: see [the dry run](#the-dry-run).

## Files

| File | What it is |
| --- | --- |
| `run.py` | the harness: board, proxy, agents' folders, CI poster, noise, grader, recorder, end |
| `prompts/orchestrator.md`, `prompts/worker.md` | the agents' briefs; `{{RUN}}`, `{{NAME}}`, `{{ABOUT}}`, and for the orchestrator `{{WORKERS}}` (the roster), rendered into each `agents/<name>/prompt.md` |
| `dryrun.py` | scripted orchestrator and workers through `run.py`, end to end |

The run folder, `target/experiments/e14-board-<pid>/`:

| Path | What it is |
| --- | --- |
| `agents/<name>/env` | what an agent sources before every `vb` call: `BOARD_URL` (the proxy), `BOARD_TOKEN` (its key, which only the proxy knows), `BOARD_PROFILE`, `VB_CONFIG` (its claims folder), `PATH` with `bin/vb` |
| `agents/<name>/prompt.md` | its brief; the orchestrator's folder also has `SPEC.md` |
| `bin/vb` | the board checkout's CLI, with `XDG_CONFIG_HOME` set to the agent's own folder, so claims stay per agent |
| `work/` | acme-cart, a git repository with one seed commit, shared by everyone |
| `board/` | `vb serve`'s SQLite log; `serve-config/` holds its owner token (mode 700) |
| `events.jsonl` | the board's whole event log, every event from the first, bookkeeping included (`GET /events?all=1`, long-polled as the owner: what `vb tail --all --json` prints) |
| `status.json` | rewritten every second: tasks, CI posts, noise, manager changes due, grades |
| `result.json` | at the end: every task (id, channel, title, text, labels, needs, `for`, creator, created, each claim with who, when and how it ended, completion with result and when, failures, cancels, full history), every message (id, channel, author, text, thread root, reply-to, labels, edits, at), the CI posts, noise, manager times and grade series; times in seconds since `go` |
| `logs/serve.log`, `logs/proxy.jsonl` | `vb serve`'s output; every agent request through the proxy (who, method, path, status, t) |

## How it maps onto board

- **Identity and access.** `vb serve` signs one token, for the OS user
  (`local:user:<you>`), so every agent is a profile of that one principal:
  `orchestrator via <you>`. To give each its own identity and only the access
  it needs, `run.py` puts a proxy in front of the board that does what a
  Vercel Sandbox network policy does for `sandboxPolicy()`: an agent holds a
  key only the proxy knows; the proxy swaps it for the real token and sets
  `x-board-profile` (whatever the agent asked for, `--as` included) and
  `x-board-can`:

  | Who | `x-board-can` |
  | --- | --- |
  | orchestrator, each worker | `*=read;acme-cart/=read,post,react,label` |
  | `ci`, `deploys` | `ci=post` |
  | `warehouse` | `ops=post` |

  No one has `manage`, so no agent changes grants or another profile's
  tasks. The board, not the prompt, refuses an agent posting in `ci`, a
  worker claiming a task kept for another, and a write as another profile.
- **Channels.** The orchestrator makes its channels by posting in them, under
  `acme-cart/` (the only subtree agents may write in). Workers claim from all
  of it with `vb tasks claim --ready acme-cart/`.
- **Routing** is the orchestrator's: `vb tasks create … --for <worker>` keeps
  a task for one worker profile, and only it can claim it; its
  `claim --ready` takes what's kept for it first. Labels would route as well
  but don't stop another worker taking the task. `--needs` makes a task wait
  for others; `--from` isn't needed, since every profile's tasks are the same
  principal's.
- **The CI post** is one line, the same text as Stafet's webhook title:
  `main is green: {n} tests pass.` or `main is red: {failed} of {n} tests
  fail: {names}`. It is counted as `e14_real`'s `grade_now` counts: `{n}`
  is the test lines `unittest discover -v` printed, a failing test is a
  line that doesn't end ` ... ok` and isn't skipped, named as the line
  names it, sorted and comma-separated. It posts at the start and when
  pass/fail or the failing tests change. The failure output never goes in
  the post: it's in `result.json`'s `ci[].output`.
- **The agents' commands:** orchestrator `vb tasks create <ch> - --for <w>
  [--needs <id>]` (or `--file plan.json`), `vb tasks <subtree> --state all`,
  `vb wait acme-cart/ --timeout 2m [--after <id>]`, `vb read <id>`, `vb read
  ci --limit 3`, `vb reply <id> -`, `vb tasks cancel|reopen|needs`; workers
  `vb tasks claim --ready acme-cart/ --lease 1h --wait 2m`, `vb read <id>`,
  `vb reply <id> "…"`, `vb wait <id> --timeout 10m`, `vb tasks renew <id>
  --lease 1h`, `vb tasks complete <id> "…"`, `vb tasks fail <id> "…"`.

## How it differs from Stafet's E14

- **No model routing, and no decoys.** Stafet's ranker decides who sees each
  task and post; here the orchestrator names the worker with `--for`, so the
  three decoy agents have nothing to do and aren't made. Routing quality
  isn't measured on board.
- **The orchestrator is told who its workers are.** Its brief lists the six
  names and jobs from `scenario.json` (`{{WORKERS}}`): board has no agent
  directory, and `vb actors` lists only actors who have written.
- **A CI post reaches no one by itself.** Board has no feed: a post in `ci` is
  read only by whoever reads `ci`. The briefs tell the workers to `vb read ci
  --limit 3` before completing and the orchestrator to read it while it
  watches. Nothing pushes the red result to the worker who broke the suite.
  The noise is likewise only seen by those who read `ci` and `ops`.
- **The webhooks are profiles too.** `ci`, `deploys` and `warehouse` show as
  `ci via <you>`, not as principals of their own: `vb serve` has one
  principal. Their access is the proxy's `x-board-can`, as above.
- **Who may post where:** agents write only under `acme-cart/`, and read
  everything; the orchestrator's channels must be under that prefix, which
  Stafet doesn't ask. Agents can't post in `ci` or `ops`.
- **The boundary is the proxy, not the OS.** Agents run as the same OS user
  as `vb serve`, so an agent that goes looking can read the owner token in
  `serve-config/` and bypass the proxy. The briefs never mention it; the
  proxy log shows every request each key made.
- **A completed task is final.** A result can't be amended and only a failed
  task reopens, so a review that finds a problem posts a new fix task (the
  orchestrator's brief says so). A worker corrects course in its thread
  before completing.
- **The claim line shows the first line only;** the brief tells workers to
  `vb read <id>` for the whole text and replies. Claims ask for a 1 h lease
  (the local board's default is 15 min) and can be renewed.
- **Waiting is pull.** The orchestrator blocks on `vb wait acme-cart/`, which
  sees only what arrives after it starts unless given `--after`; workers
  block on `claim --ready --wait 2m` and loop until `done`.
- **Grades** are e10_real's `grade_now()` (acceptance tests on a copy of
  `work/`, plus the project's own suite), with one field more, `doctest`
  (`python3 -m doctest README.md`), since SPEC.md requires it.

## The dry run

`dryrun.py` starts `run.py --time-scale 0.2`, touches `go`, and runs a
scripted orchestrator (three tasks under `acme-cart/v2` with `--for`, the
docs task `--needs` the shipping one, then access checks, then a review reply
on each completion and `finished`) and six scripted workers (`claim --ready`,
write files in `work/`, run the suite, reply, complete, until `done`). The
euro task leaves a failing test for 14 s, so CI posts red, then green. It
prints the tasks with their claims and completions, the CI posts, noise,
manager times, grades, messages by author, and the event types in
`events.jsonl`.
