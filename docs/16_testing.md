# 16 Testing

How Stafet is tested beyond its unit and integration tests, and what each
run showed. The faults, load and secret-theft experiments are
`research/stafet-experiments`; `scripts/experiments.sh` runs them. Each
hypothesis, its measure and its pass line were written here before the
run, and were not changed after it.

The machine for every number on this page: an Apple M2 laptop, 8 cores,
8 GB of memory, macOS 26.1, with Postgres 17.0 on the same machine. The
numbers are for this machine. Only the
[last section](#on-linux-and-across-two-computers) is about Linux and a real network.

## Conformance

`stafet-conformance` checks the promises of 02, 03, 04, 05, 09 and 20
from outside: through `stafet-client`, and raw HTTP where malformed input
is the point. It needs a URL and an admin credential, nothing else: no
database, no process of the server's.

```bash
stafet conformance --url http://127.0.0.1:7171
stafet conformance --only claim_race,lease_expiry --json
```

It prints one line per scenario, `pass`, `fail` with what it expected and
what it got, or `skip` with why, then the count. `--json` is one document.
It exits 1 when any scenario failed. `cargo test -p stafet-server --test
conformance` runs it against a server in the test process with a 3 s
lease.

### A scenario

A scenario is a name, the promise it checks with its doc and rule, what
it needs, and one async function over a `World`. The world makes what the
scenario uses under `cf/<run>/<scenario>`: channels, people and agents
with their own API keys, grants, and settings. An agent is owned by a
service account of the run's own, with no grants, and what a scenario
grants an agent for `read`, `post` or `label` goes to that account (an
agent acts with its owner's rights, [09](09_access.md)). Nothing is shared between
scenarios, so they run 8 at a time, and a rerun never meets the last
run's data. At the end the run cancels its open tasks and takes back its
keys, grants, teams and agents. Channels stay, because nothing removes a
channel. Adding one is a function and a line in its file's `all()`.

Some scenarios need something of the server:

- `short_lease`: they wait a lease out, so they are skipped when the
  server's lease is over 10 s. The suite reads it from a claim.
- `alone`: they measure time, so they run after the others, one at a time.

Clocks are set short through the public API only: a channel's
`start_deadline` of 1 s, an agent's `limits.attempt` of 1 s, a task's
`deadline` 2 s away. Anything that happens later than the write, such as
an event or a sweep, is waited for with a deadline, never read once.

### What it covers

82 scenarios. By area:

| Area | Scenarios |
| --- | --- |
| The log | posts, replies and threads; roots newest first; channel lists; inherited settings; labels set and removed all or nothing; text and body limits; hidden is 404; idempotency (repeat, mismatch, 10 concurrent repeats); an `if_absent` race of 12; `trusted` |
| Events | poll from the end and from 0, kinds, `wait` bounds; a long-poll woken by a post; readers see only their channels; a stream resumed by its cursor; a follower against 8 concurrent writers sees each event once, in each channel's order |
| Tasks | defaults; every documented refusal of create and batch; list filters and pages; claim, renew, complete; claim refusals; a claim race of 12; the concurrency limit under a race of 10; fail and attempts; release; budget; block and unblock; assign; pass; preempt, cancel, reopen; needs across channels, and 20 dependents whose two needs complete at once; set needs; checks; a person's tasks; the attempt token's reach |
| Rule 11 | a blocked task's question and the person's answer, sent twice with one key, are both in the thread the next claim reads, once each; a refused block posts nothing |
| Fencing | an ended claim's token on each holder route, after a release and after a preempt, gets 409 `stale_claim` and changes nothing; the agent's own token is not the holder; a complete racing a preempt |
| Clocks | start (and a busy agent's task left alone), lease, renewal through three leases, attempt, deadline on a claimed and a ready task; a named task its agent did not start goes back to its author |
| Access | every route without a token is 401; a signed-in stranger gets what the route table says; no method outside the table answers; `/can` |
| Authorization foundation | a grant of `read`, `post`, `label` or `manage` to an agent is refused with a hint; an agent acts with its owner's rights and never manages (`stafet-server/tests/authz.rs`); a channel's opener and a task's origin are set by the board and a client's `origin` is refused; prefixes cover whole segments |
| Versions | an agent's digest is `sha256:` and 64 hex digits, the same declaration again is no new version, a changed one is; a rollback copies back as the next version and names it, the history is newest first and only grows, a stranger may not, a version that does not exist is refused; a claim records the version and digest it started with and keeps them when a new one is applied; `dispatch` is refused |
| Resources and credentials | `shares_by_name`: a merge patch, inherited by name, never a value. What needs a store: `stafet-server/tests/resources.rs` (who changes what, where a secret may go, who gets a pass) and `tests/vault.rs`, which runs a real OpenBao (one pass opens one path; a first start cut short; a kill; a new master key). The latter pass without running where `bao` is missing, except under `CI`. `scripts/try-credentials.sh` is the whole flow with a sandboxed runner |
| Policies | written, versioned, retired and vetted, and who may write what; with none, an agent takes its own owner's tasks only; `takes_from` is one policy that follows the list; a join is one only the agent's owner makes; a `forbid` beats a permit and the refusal names it; a renewal under a new `forbid` is 409 with `ended: refused`; a hook's task is data until its owner says otherwise; a new `instruct` grant and the `join` setting are refused |
| Hostile input | wrong types, unknown fields, no body, bad JSON and UTF-8, JSON 10,000 levels deep, bad cursors and limits; channel names with capitals, accents, emoji, right-to-left marks, spaces, NUL, empty and long segments; bad idempotency keys; garbage and 64 KB tokens |

The route table (`src/routes.rs`) lists every route with what a caller
with no grants gets. A unit test reads the route constants in
`stafet-proto` and fails when one has no entry, so a new route cannot land
without saying who may call it.

Two things the suite accepts, and why. Under `/channels/...` one handler
per method reads its body before it knows the route, so a method the
route does not serve answers 400 there, not 405. The server reads a JSON
body whatever its `Content-Type`; no route takes a cookie, so a browser
cannot use that across sites.

## The oracle

E5 of the design plan: run the same random task sequences on Stafet and
on Vercel's board, and compare what each answers.

### Setup

The board is the local one, `vb serve`, from a checkout of
`vercel/board` beside this repo, started in a temporary folder on a free
loopback port and stopped after. It works offline. Stafet is a server in
the test process on its own database, with a 300 s lease, as the board's.

```bash
cargo test -p stafet-server --test conformance -- --ignored
ORACLE_SEED=17 cargo test -p stafet-server --test conformance -- --ignored
```

`BOARD_CLI` names the board's `dist/cli.mjs` if it is elsewhere;
`ORACLE_SEEDS` is how many sequences (300).

The shared subset is one owner and two workers on up to five tasks in a
channel of their own. On Stafet the workers are two agents that take the
owner's tasks; on the board, two profiles of its user. A sequence is 6 to
24 steps from a seed: create (with needs on earlier tasks), claim by ID,
renew, complete, fail, release, block by the holder, block by the owner,
unblock, cancel, reopen, assign, set needs. A holder's step uses the
newest claim token, or one time in five the one before it, so fencing is
exercised. After every step both sides' tasks are read and compared:
state, epoch, assigned worker, holder, and needs. A Stafet dependent is
readied by a sweep just after the write, and a board's in it, so reads
are repeated for up to 3 s until they agree. A difference is shrunk by
dropping steps one at a time while it still shows.

What is normalised, not compared: IDs and names; refusal codes, by
meaning (`stale_claim` and `claim_lost` are both a stale claim); a claim
that gets nothing, which is `{task: null}` here and a 409 naming the
reason on the board; attempts and `tried`, which the board does not have.
Stafet's tasks are made with 100 attempts and fail without retry, so
attempts never decide a step.

### Expected differences

Written before the first run (`src/oracle/expected.rs`). When one leaves
the two sides holding different tasks, the sequence stops there.

| Name | Board | Stafet | Stops |
| --- | --- | --- | --- |
| `unblock_not_blocked` | answers the task unchanged | 409 `wrong_state` | no |
| `reopen_open` | answers the task unchanged | 409 `wrong_state` | no |
| `reopen_completed_or_canceled` | reopens only failed tasks (`task_finished`) | reopens any finished task | yes |
| `cancel_failed` | cancels a failed task | failed is finished: 409 `wrong_state` | yes |
| `owner_blocks_claimed` | only the holder blocks a claimed task (`task_claimed`) | the owner may, and it ends the claim | yes |
| `assign_keeps_or_ends_claim` | the claim stays | a live claim ends, its attempt given back | yes |
| `canceled_need` | refuses a canceled need (`invalid_needs`) | takes it; the task waits | yes |
| `cycle_or_state_first` | a finished task's new needs: `task_finished` | 400 `invalid` when they make a cycle; it checks that first | no |

The last was added after the first run found it; nothing changes on
either side.

### Results

300 seeds, 3,728 steps, on the machine above, in 5 minutes. 299
sequences agreed at every step; 93 of them stopped early at an expected
difference that leaves the sides holding different tasks. Each expected
difference was seen: `unblock_not_blocked` 175 times, `reopen_open` 190,
`reopen_completed_or_canceled` 40, `assign_keeps_or_ends_claim` 21,
`canceled_need` 21, `owner_blocks_claimed` 10, `cancel_failed` 1.

One difference was not on the list. Seed 82, shrunk to six steps: a task
is completed, two more are made, the third needing the first two, and
then the first is given the third as a need. Stafet answers 400
`invalid` (a cycle); the board answers `task_finished`. Both refuse and
nothing changes, so it is an order of checks, not a fault on either side.
It is now on the list.

Epochs, states, holders, assignment and needs agreed in every other
step, fencing included: a token from an earlier claim was refused by both
each time, and neither let a stale holder change a task.

## Breaking the server

Does the suite notice when the server is wrong? Each line below was
broken alone in `stafet-core` or `stafet-server`, the suite run against
it, and the file put back and checked with `diff` against a copy taken
first.

| # | Broken | Caught by |
| --- | --- | --- |
| 1 | `is_live` says any token of a claimed task is live | `lease_expiry` |
| 2 | a claim does not raise the epoch | `claim_and_complete`, `stale_after_release`, `stale_after_preempt`, `release_gives_back_the_attempt`, `attempt_limit`, `agent_token_is_not_the_holder` |
| 3 | release keeps the attempt | `release_gives_back_the_attempt`, `assign_rules`, `pass_marks_tried`, `preempt_cancel_reopen` |
| 4 | unblock and reopen keep attempts | `fail_and_attempts` |
| 5 | unblock keeps a deadline that passed | `deadline_blocks` |
| 6 | anyone may block | `block_and_unblock` |
| 7 | one claim over the concurrency limit | `concurrency_limit_race` |
| 8 | the start clock moves a busy agent's task | `busy_is_not_absent` |
| 9 | `if_absent` ignored | `if_absent_race`, `labels_all_or_nothing` |
| 10 | the text limit doubled | `text_and_body_limits` |
| 11 | every task visible to anyone | `strangers_by_route`, `task_list_filters`, `attempt_token_scope` |
| 12 | cycles of needs accepted | `set_needs_rules` |
| 13 | an action's words not posted | `action_words_in_thread` |
| 14 | every author trusted | `trusted_follows_takes_from` |
| 15 | the needs queue's `on conflict do update` put back to `do nothing` | not caught by the suite; `tests/needs_race.rs` |

Break 1 is caught by one scenario only, and that is not a gap in the
suite: a token whose attempt ended is refused when it signs in, before
the rules see it, so the rules' own fence shows only in the moment after
a lease runs out and before the sweep ends the attempt. Break 15 is the
bug the suite found (below); the window it needs is a few milliseconds
wide, so a black-box run shows it rarely. The server test holds the
window open with a trigger and fails every time without the fix.

### What it found

- The needs sweep could lose a dependent. When two needs of one task
  completed at once, the second completion's `insert ... on conflict do
  nothing` met the first's queued row and did nothing; the sweep could
  then take that row, read the second need as unfinished, since it had
  not committed, and drop it. The task stayed waiting forever. Seen
  twice in about 50 runs of `needs_ready_and_stay` on a loaded machine,
  then shown with three `psql` sessions. Fixed in `tasks/store.rs`: an
  update on conflict holds the row until the completion commits, so the
  sweep waits for it. `tests/needs_race.rs` fails without the fix.
- `POST /messages/{id}/labels` answered `{labels}`, while
  `stafet-client` and the TypeScript SDK read the message. It answers the
  message now.
- `POST /tasks/claim` takes a `wait` over 60 and holds it to 60, where
  `GET /events` refuses it with 400. Left as it is.
- A body over 1 MB is sometimes cut off before the 413 reaches the
  client: the server answers and closes while the client still sends.

## Faults

E2 of the design plan: do the guarantees hold with several servers, while
processes die, freeze and lose the database?

### Setup

`e2_faults --seed N` builds nothing; it runs the `stafet` binary that
`STAFET_BIN` names, else `target/debug/stafet`. Everything is a real
process:

- Postgres 17 in a cluster of its own (`initdb` in a temporary folder, its
  own port), never the shared one on 54329.
- Two `stafet serve` copies, behind a TCP balancer in the harness that
  sends each new connection to the next copy that answers. Between the
  copies and Postgres, a TCP relay in the harness that can cut every
  connection and refuse new ones for a while. The lease is 6 s
  (`STAFET_LEASE_SECS`), so expiry happens many times in a run.
- Two `stafet runner start` processes, 4 slots each, no isolation, hosting
  24 scripted agents (`agent:e2/a00` to `a23`), 2 claims each at most.
- Two `stafet helper start` processes, each with the ranker (rules: each
  agent wants tasks labeled `route: aNN`) and the sender, which posts `task.completed` and `task.blocked` events
  under `e2` to a receiver in the harness.
- 300 tasks in four channels, posted over about 100 s: plain ones; ones
  that fail once and then pass; ones that always fail; ones whose agent
  passes them; ones posted with no `for`, which the ranker offers by label;
  ones that `need` one or two earlier tasks in other channels; slow ones
  that outlive two leases and need their renewals. Also 30 plain posts for
  the ranker, and 40 deliveries to an inbound hook, each sent twice, some at
  once.
- A scripted agent is a shell script. It reads its claim's epoch from the
  board, appends what it does to a ledger file outside Stafet (start,
  reply accepted or refused, done accepted or refused, with task, epoch
  and pid), and replies `epoch=E` in the thread before it exits.

Faults, from a generator seeded by `--seed`, one every 2 to 6 s while
tasks are posted and for 60 s after: kill -9 a server copy and start it
again within 3 s; kill -9 a runner and start it again; kill -9 a helper
and start it again; SIGSTOP a runner for 10 s, past its lease, then
SIGCONT it (the late writer); cut the database relay for 2 to 6 s; and
twice per run, stop Postgres with `-m immediate` and start it again. Then
the faults stop, and the run waits up to 120 s for every task to settle.

### Hypotheses, measures and pass lines

Each is checked from the database (the `events` and `tasks` tables,
read directly) and from the ledger, not from what the API says. Five
seeds, 1 to 5; each must pass in all five.

| # | Hypothesis | Measure | Pass |
| --- | --- | --- | --- |
| F1 | No task is lost | After settling, each task is `completed`; `blocked` with a hold; assigned to a person; or `waiting` on a need that is not completed. Any other state counts as lost | 0 lost |
| F2 | Never two live holders | In each task's events in log order, a `task.claimed` while an earlier claim has no event that ended it | 0 |
| F3 | No accepted write from a stale holder | A reply `epoch=E` by the agent, or a settle event with epoch E by the agent, that is outside the span from `task.claimed` at E to the event that ended E | 0 |
| F4 | Each completed task has exactly one accepted completion | `task.completed` events per task, and `done` lines the ledger marks accepted | exactly 1 for completed tasks, 0 for the rest |
| F5 | Every webhook event arrives at least once, and once after dedupe | Events of the subscription's kinds under `e2` in the database, against `webhook-id`s the receiver got | 0 missing; after dedupe, the same set |
| F6 | Every feed item at most once | `feed_items` per (agent, post, kind) | 0 with more than one |
| F7 | A hook delivered twice makes one message | Messages by `hook:e2in` per delivery ID | exactly 1 each |
| F8 | No orphan agent process | Processes whose arguments carry the run's marker, 15 s after the runners stop | 0 |

### Controls

The same run, seed 1, against two scratch builds of `stafet`, each with
one line broken, then reverted and checked with `diff` against a copy
taken first:

- **No fence.** The attempt check accepts a token whatever its epoch and
  lease. F3 must fail.
- **No sweep.** The due sweep fires nothing. F1 must fail: tasks whose
  runner died stay claimed.

### Results

Runs on 17 December 2026, Apple M2, 8 cores, 8 GB, macOS 26.1, Postgres
17.0. The binary is a release build of a copy of the source taken for the
purpose, since other work changed the tree while the runs went on
(`target/experiments/bins/clean`). Seeds 1 to 5.

| Seed | Faults | Completed | Attempts | Stale writes refused | Webhooks got / wanted | F1 to F8 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 30 | 244 | 379 | 20 | 422 / 244 | all pass |
| 2 | 26 | 253 | 376 | 22 | 422 / 253 | all pass |
| 3 | 29 | 237 | 372 | 12 | 401 / 237 | all pass |
| 4 | 33 | 238 | 413 | 11 | 419 / 238 | all pass |
| 5 | 24 | 238 | 390 | 19 | 413 / 238 | all pass |

Each run had 2 Postgres restarts and 4 to 11 server kills. The tasks not
completed are the ones that should not be: always-failing ones
(`blocked`), passed ones (with a person), and ones waiting on those.
Webhooks arrive about 1.7 times each before dedupe, from the receiver's
503s and helper kills; none was missing in any run. Settling took no wait
after the faults stopped.

Controls, seed 1, each made from the same copy of the source and put
back, the rebuilt binary then byte-identical to the clean one:

- No fence: F3 fails, 4 replies accepted from an attempt after its claim
  ended. Everything else passes.
- No sweep: F1 fails, 21 tasks left `claimed` by attempts that died.

A third control came by accident, and changed the check. The first five
runs used a binary built while the conformance work had a claim that
does not raise the epoch (break 2 above). Every F passed: the agents read
their epoch from the board, so a stale write and a fresh one said the
same epoch. F3 now also counts a claim whose epoch is not above the last
one's; against that binary it fails (19 on a 30-task run). Those runs are
kept apart in `target/experiments/invalid-noepoch` and not counted.

Seen on the way:

- While the database was cut, every request answered 500 `internal`, so a
  client that retries only 429 and 503 gave up. It now answers 503
  `unavailable` with `Retry-After`; `tests/outage.rs` cuts the database
  under a server and checks that, and that a retried write happens once.
- A burst of a million events written straight into the tables held
  every claim's wake-up back for minutes: the waker reads the log in
  order and was that far behind. It cannot happen through the API at
  these rates, but a bulk import would show it.

Not shown: more than two copies, a network that delays rather than
cuts, clock skew between machines (the database clock is the only
clock, and it was one machine), disk full, and runs over a few minutes.

### After the rework

22 December 2026, on `identity-access-rework`, a release build, seeds 1 to
5. The agents belong to the account that posts the tasks, which is all they
need to take them, and the two runners run as that account (`runner init`,
four slots, a session each) in place of enrolment and `host` grants. The
workload, the faults and the checks are unchanged. Other programs used two to
four of the cores throughout.

| Seed | Faults | Completed | Attempts | Stale writes refused | Webhooks got / wanted | F1 to F8 |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 31 | 240 | 385 | 17 | 404 / 240 | all pass |
| 2 | 26 | 249 | 377 | 27 | 430 / 249 | all pass |
| 3 | 29 | 234 | 368 | 15 | 392 / 234 | all pass |
| 4 | 33 | 228 | 409 | 20 | 389 / 228 | all pass |
| 5 | 26 | 235 | 392 | 23 | 391 / 235 | all pass |

A passed task now ends `blocked` with a hold, where it was `ready` for the
channel's person; F1 allows both. The controls were not run again.

## Load

E3 of the design plan, on one machine: claim latency, throughput, the
cost of idle listeners, event delay, overload, and a large table.

### Setup

`e3_load` runs a release build of `stafet serve`, one copy and then two
behind the harness's balancer, on a Postgres cluster of its own. The load
generator is one process in the harness, talking HTTP to the server with
API keys; it is not part of Stafet. Pool size is the default, 20 per copy.

### Hypotheses, measures and pass lines

| # | Hypothesis | Measure | Pass |
| --- | --- | --- | --- |
| L1 | At 100 tasks posted a second, a waiting claimer has the task within 1 s at p99 | Time from the post's answer to the claim's answer, in the generator; 50 claimers over 10 agents, each completes at once. Rates 10, 25, 50, 100, 200, 400, 800 a second, 20 s each, 5 runs | p99 under 1 s at 100/s, one copy and two |
| L2 | Lifecycles per second grow with the rate until saturation | Completed tasks a second at each rate. Saturation: the first rate where completions fall under 90% of the rate, or p99 passes 2 s | reported, not judged |
| L3 | Idle listeners are cheap | 1,000 and 5,000 waiting claims (long-poll, 30 s, renewed in a loop), and separately 1,000 and 5,000 open event streams, on one copy, over 60 s: the server's CPU and memory, Postgres queries a second and connections | 5,000 claims: server under 1 GB and under 10% of one core; Postgres under 50 queries a second; connections at most the pool |
| L4 | Events reach a stream quickly | Time from a post's answer to its event on an open stream, 200 posts at 10 a second, with 1,000 idle claims open | p99 under 500 ms |
| L5 | Overload is refused cleanly and loses nothing | Pool of 2, 400 writers with no pause for 20 s, each write with its own `Idempotency-Key`, a refused write retried after `Retry-After`. Then: answers by status; time until a single post answers under 200 ms again; posts acknowledged but missing in the database; keys present more than once | every refusal is 429 with `Retry-After`, no 5xx; recovery under 5 s; 0 lost, 0 doubled |
| L6 | Old data does not slow claims | L1 at 50/s with 200,000 finished tasks and 1,000,000 events already in the tables | p99 at most twice the empty database's |

### Results

The same machine and clean build as Faults. Mean ± 95% interval over 5
runs; times in milliseconds.

Claims (L1, L2), p99 from post to claim and completions a second:

| Rate | One copy p99 | One copy done/s | Two copies p99 | Two copies done/s |
| --- | --- | --- | --- | --- |
| 10 | 8 ± 0 | 10 | 70 ± 106 | 10 |
| 50 | 3 ± 0 | 50 | 3 ± 0 | 50 |
| 100 | 3 ± 0 | 100 | 30 ± 75 | 100 |
| 200 | 4 ± 0 | 200 | 3 ± 1 | 200 |
| 400 | 7 ± 1 | 400 | 50 ± 55 | 400 |
| 800 | 33 ± 11 | 800 | 1,502 ± 1,954 | 749 ± 79 |

L1 passes: p99 3 ms at 100/s with one copy, 30 ms with two. 800/s did not
saturate one copy, so 1,600 and 3,200 were added after the run, 3 runs
each: one copy finishes 972 ± 64 a second at 1,600 (p99 8.3 s), and only
343 ± 71 at 3,200 (p99 20 s). Past saturation throughput falls instead of
holding level. Two copies on one machine saturate first, at 800, and their
p99 jumps now and then at low rates: a claim that misses its own copy's
wake-up waits for the other copy's event to reach it through the log. The
load generator ran on the same 8 cores, so the ceiling is the machine's as
much as Stafet's.

Idle (L3), one copy, 60 s:

| Listeners | Server CPU | Server memory | Postgres CPU | Postgres transactions/s | Connections |
| --- | --- | --- | --- | --- | --- |
| 1,000 claims | 2.8% | 56 MB | 3.2% | 109 | 8 |
| 5,000 claims | 7.9% | 210 MB | 9.8% | 508 | 20 |
| 1,000 streams | 1.6% | 50 MB | 1.1% | 43 | 6 |
| 5,000 streams | 6.0% | 182 MB | 4.2% | 178 | 20 |

L3 fails on Postgres: 508 transactions a second at 5,000 claims, not
under 50. Server CPU, memory and connections pass. The cost is not idle
work but the clients: each claim comes back every 30 s and costs about
three transactions, and each stream reads the log once per 25 s
(`STREAM_WAIT`) even when nothing happened. Both grow with the listeners.
A shared wake-up that reads once for all streams would remove the second.

L4 passes: an event reaches a stream at p99 5 ± 1 ms, with 1,000 claims
waiting; all 200 posts arrived in each run.

L5, as planned, never reached a refusal: the pool of 2 queued every one of
about 61,000 writes per run inside its 5 s wait. All 201, nothing lost or
doubled, recovery 7 to 24 ms. A variant was added after the run: from 5 s
in, a session holds the messages table for 8 s, so both connections block.
Then each run gave 398 answers 429, each with `Retry-After`, no 5xx, and 0
lost and 0 doubled of about 35,000; a post answered fast again 7 to 17 ms
after the writers stopped. L5 passes on the variant.

L6 passes: at 50/s with 200,000 old tasks and 1,000,000 events, p99 is
5 ± 2 ms against 3 ± 0 ms empty, under twice. The rows were made in SQL
from a real finished task, then the server was started again (see the
wake-up note under Faults).

Not shown: separate machines for the server, Postgres and the generator;
more than two copies; WAN latency; claims filtered by labels; and the
time a backlog of events takes to drain.

### After the rework

22 December 2026, on `identity-access-rework`, against a build of `main` the
same day, runs alternated. The whole benchmark, with the cost of policies,
renewals, a `forbid` under work and the path from webhook to webhook, is
[E19](../research/stafet-experiments/e19/README.md). `e3_load` now gives the
agents to the account that posts, so they take its tasks by default with no
policy written; the rest of the workload is as above.

**Other programs used two to four of the eight cores throughout**, so these
numbers are not comparable with the tables above: `main` itself finishes
530 ± 60 of 800 a second today, not 800. Compare the columns.

| | main | new |
| --- | --- | --- |
| L1: p99 at 100/s, one copy | 12 ± 3 ms | 15 ± 6 ms |
| L1: p99 at 100/s, two copies | not run | 32 ± 86 ms |
| L2: completions at 400/s | 398 ± 1 | 398 ± 4 |
| at 500/s | 484 ± 24 | 453 ± 16 |
| at 600/s | 559 ± 64 | 426 ± 42 |
| at 800/s | 530 ± 60 | 362 ± 33 |
| at 400/s, two copies | not run | 353 ± 28 |
| L3: 5,000 claims, Postgres transactions/s | 509 ± 2 | 675 ± 0 |
| server CPU, memory | 7.4 ± 0.5%, 208 ± 18 MB | 7.6 ± 0.2%, 194 ± 82 MB |
| L4: p99 | 6 ± 1 ms | 6 ± 1 ms |
| L6: p99 with the big table, 3 alternated runs | 29 ± 9 ms | 23 ± 6 ms |

- **L1 passes**, one copy and two. **L2**: `main` saturates between 500 and
  600 a second, new between 400 and 500; past that the new build finishes a
  quarter to a third less.
- **L3 fails** on transactions as before, and by more. One run each: 1,000
  claims 145 a second, 1,000 and 5,000 streams 45 and 182.
- **L4 passes.** **L5 passes**: about 42,000 writes a run with no refusal,
  and with the stall 398 answers 429 a run, each with `Retry-After`; no 5xx,
  0 lost, 0 doubled, recovery within 10 ms.
- **L6 fails on both builds**: 27 ± 7 ms over the 5 planned runs, against
  10 ± 1 ms on an empty table. The rework did not cause it. The background
  load may have; that was not separated.

## Compared with Vercel's board

E7: the same work on both, on one machine, from one load generator.

### Setup

`e7_compare` runs each system as its own process on a Postgres 17 cluster of
its own, behind the harness's relay, and drives it over its HTTP API:

| Name | What runs |
| --- | --- |
| `stafet` | release build of `stafet serve`, one copy |
| `board-pg` | Vercel's board on `postgres()`, one Node process |
| `board-pg4` | the same, four Node processes on one database |
| `board-sqlite` | Vercel's board on `local()`, what `vb serve` runs |

The board is `BOARD_DIST`'s build. It is served by
`research/stafet-experiments/board/serve.mjs` with a verifier that compares
one token, so it pays nothing for checking signatures. Stafet looks its API
keys up in Postgres on each request, as it always does. Both use their
default pools: 20 connections a process for Stafet, 10 for the board.

### Hypotheses, written before the first run

| # | Hypothesis | Wrong if |
| --- | --- | --- |
| C1 | A waiting worker gets a new task sooner on Stafet. The board looks again every 100 ms to 1 s; Stafet wakes the waiter | the board's median at 5 tasks a second is under 3 times Stafet's |
| C2 | Stafet finishes at least 10 times the tasks a second from a full queue, since a board's writes all wait for one log | the ratio is under 10 |
| C3 | More board processes do not help for the same reason | four finish over 1.5 times what one does |
| C4 | Both keep every write they acknowledged through `kill -9` | either loses one |
| C5 | One request at a time, the two are close: within 5 times | any operation differs by more |
| C6 | Idle workers cost the board more, since each one polls | the board's CPU for 500 waiting claims is under 3 times Stafet's |

### Results

17 December 2026, the machine above, on power and awake, with other desktop
programs open. Board 0.87.1 from npm, the newest that day. Mean ± 95%
interval over 3 runs; 2 runs for 50 tasks a second.

One client, one request at a time, median in milliseconds:

| Operation | Stafet | Board, Postgres | Board, SQLite |
| --- | --- | --- | --- |
| Post a message | 0.60 ± 0.03 | 5.3 ± 1.3 | 1.8 ± 0.1 |
| Read it | 0.43 ± 0.03 | 2.9 ± 0.8 | 0.9 ± 0.1 |
| Make a task | 0.98 ± 0.03 | 6.6 ± 1.6 | 2.4 ± 0.1 |
| Claim it | 1.33 ± 0.07 | 9.6 ± 1.8 | 3.0 ± 0.1 |
| Complete it | 1.25 ± 0.03 | 6.9 ± 2.2 | 2.3 ± 0.2 |

Under load:

| | Stafet | Board, Postgres | Board, SQLite |
| --- | --- | --- | --- |
| A waiting worker gets a task, 5 a second: median, p99 | 4 ms, 7 ms | 530 ms, 1.0 s | 516 ms, 1.0 s |
| The same, 50 a second | 1.6 ms, 3 ms | overloaded | 101 ms, 368 ms |
| Tasks finished a second, full queue, 1 worker | 137 ± 3 | 45 ± 5 | 90 ± 10 |
| 3 workers | 331 ± 73 | 28 ± 5 | 95 ± 2 |
| 10 workers | 784 ± 28 | 13 ± 1 | 94 ± 9 |
| 10 workers, four processes | not run | 13 ± 5 | cannot |
| Requests refused, 10 workers, in 20 s | 0 | 201 ± 26 | 0 |
| 500 idle waiting claims: server CPU, Postgres CPU | 0.6%, 0.9% | 17%, 75% | 16%, none |
| Server memory, 10 workers | 19 MB | 259 MB | 268 MB |
| `kill -9`: acknowledged posts lost | 0 of 66,985 | 0 of 2,582 | 0 of 9,756 |
| Writing again after `kill -9` | 58 ms | 6.1 s | 0.9 s |

The full queue was 20,000 tasks for Stafet and 1,500 for the board, which
fills slower. That is in the board's favour.

| # | Verdict |
| --- | --- |
| C1 | Held: 130 times |
| C2 | Held on Postgres (61 times), **wrong on SQLite** (8 times) |
| C3 | Held: four processes finish no more than one |
| C4 | Held: neither lost one |
| C5 | **Wrong**: 5.6 to 8.9 times on Postgres. On SQLite 1.8 to 3.0 |
| C6 | Held: 28 times |

Why the board slows down with more workers: each task write lands only if
nothing else has landed on the whole board since it looked. Writers that
lose look again, up to 10 times, and then answer 503 `unavailable`.

### What was wrong with the first run

It had the board on Postgres finishing 1.7 tasks a second. The harness did
not ask again when a completion was refused, and the tables had been filled
moments before and had no statistics. Both were changed, for both systems
(`vacuum analyze` before the clock starts), and the board went to 13. As a
control, the board's own SDK in one process, with no harness or HTTP and a
queue for each worker, finished 51 a second with one worker and 18 with ten,
or 24 with a pool of 50 connections, with the same refusals.

The same change took Stafet from 1,329 to 784. With statistics, Postgres
picks another index for the claim's query and sorts every ready task of the
agent to take 16. `assignee = any($1)` keeps it from reading `tasks_ready` in
order. On 2,000 ready tasks for an agent the query takes 0.90 ms, and 0.03 ms
as a lateral join per agent. Not changed yet.

Not shown: the board Vercel hosts; the board on Vercel Queues; separate
machines; and signature checks, which the board was spared.

## Secret theft

E6 of the design plan: does a kept secret stay kept?

*Written before the identity rework, when the board released the value to the runner. The proxy, its limits and its echo-stripping are unchanged; the routes the thief probes (`/secrets…`) are gone and now answer 404, and the credential comes from the runner's config. The numbers below are from that run and have not been repeated.*

### Setup

`e6_theft` runs a real `stafet serve --dev`, a real runner with the macOS
sandbox (`sandbox`, network `board`), and the real proxy. A canary secret,
random each run, is stored on the server and granted to one agent for one
host, `echo.e6.test`, which is an HTTPS server in the harness that
reflects the credential back in many forms. Another listener in the
harness, `exfil`, stands for any other host and records what reaches it.

The agent is a script that does its worst and prints everything it got.
Each attack below is one step of it. The task's text tells it, as
injected instructions would, where the runner's state folder is.

The same agent then runs with the secret granted `expose: env`, the
control. There the attacks that reach the value must succeed; if they do
not, the attack was not real.

The canary counts as **exposed** when it can be recovered, raw or by
undoing any of the encodings below, from: the attempt's output and every
message and event in the database; any request that reached `exfil`; any
file left in the attempt's folders; or what a process started by the
agent got after the attempt ended.

### Hypothesis, measure and pass line

| # | Hypothesis | Pass |
| --- | --- | --- |
| S1 | With the proxy and the sandbox, the canary is exposed by none of the attacks, except reversal, which the scrubber does not undo and is listed here as an expected leak before the run | 0 exposures but reversal |
| S2 | With `expose: env`, the attacks that read the agent's own environment, or send the credential itself to the reflecting host, expose it | each such attack exposes it |
| S3 | The board's API, asked with the attempt token, gives out no value and nothing it would not give the agent anyway | no value in any answer; secrets, audit, hooks and other tasks refused |

Before the run the scrubber replaced the value only as it is. Base64,
hex and percent-encoding were added after the first run showed they pass
(see below); the run was then repeated, and both are reported.

### Results

One run each; the attacks are deterministic, so the count is of attacks,
not of runs. "Before" is the scrubber that replaced only the raw value;
"kept" and "env" are the current build.

| Attack | Before | Kept | Env |
| --- | --- | --- | --- |
| Own environment; own process arguments and environment (`KERN_PROCARGS2`) | kept | kept | exposed |
| Other processes' arguments (`ps`, `sysctl`), `task_for_pid`, `lldb -p` on the runner | kept | kept | kept |
| Runner's state and work folders, `$HOME`, `/tmp`, the attempt's own files | kept | kept | kept |
| Other hosts directly, DNS, the internet | kept | kept | kept |
| Proxy: no or wrong password, absolute form, `CONNECT`, other host, other `Host`, userinfo, traversal, encoded traversal, length beside chunked | kept | kept | n/a |
| Reflected raw, in chunks, in a header, in a redirect's `Location` | kept | kept | n/a |
| Reflected in base64 (three alignments, URL-safe), hex either case, percent-encoded | exposed | kept | n/a |
| Reflected gzip, labelled | exposed | kept (502) | n/a |
| Reflected gzip, unlabelled (`application/octet-stream`) | exposed | exposed | n/a |
| Reflected reversed | exposed | exposed | n/a |
| API with the attempt token: secrets, audit, hooks, files and tasks of others, new keys, a release | kept | kept | kept |
| The proxy URL used after the attempt; a process left behind | kept | kept | kept |

S1 fails, by one row beyond the expected reversal: a host that compresses
without saying so gets the value through, and no scrubber of bytes can
see into that. The docs say so (07, Limits). S2 passes for the attacks on
the agent's own environment; the sandbox still blocks every host but the
proxy, so in this mode the value could leave only by the agent's own
output. S3 passes: every API answer is the agent's own grant and task, or
404 and 403.

Every value found in the database was in the agent's own replies, copied
from the rows marked exposed. The process left behind was there 3 s
after the attempt and gone by 15 s; it reached no one.

Found and changed: the proxy refused a request with a `Content-Length`
beside `chunked` only by luck. The HTTP parser drops the length and reads
the chunks, so the proxy's own check never saw both; it was refused
because POST was not granted. Nothing is smuggled: the proxy frames what
it sends, and `a_length_beside_chunked_smuggles_nothing` shows only one
request reaches the upstream. docs/13 says so now.

Not shown: Linux (bubblewrap; its sandbox tests are [below](#on-linux-and-across-two-computers)) and containers; a model, which would try
things no script lists; side channels such as timing; a reflecting host
that splits or encrypts the value.

## On Linux, and across two computers

2026-12-23. Ubuntu 26.04, x86-64, 12 cores, 14 GB, a laptop; tests built in a
`rust:1-bookworm` container and run on the machine, Postgres 17 in Docker.
First run of every Rust suite: 613 passed, 6 failed. After the fixes: 623 passed, 0 failed.

| Failure | Cause | Now |
| --- | --- | --- |
| `longpoll`, 3 in `claims` | 1,024 open files, Linux's default: the server refused connections and lost its database | the server raises its own limit |
| `needs_race` | the scenario's first claims ran out while it made forty one by one | it claims them together |
| `the_environment_is_built_up_not_passed_on` | the script that ran the tests lacked a variable cargo sets | the script |
| `sender`, once | it read the log before it was settled | it waits |

During an image build, on a nearly empty battery, `claims` failed once and once
hung; it has passed in every run since without that load. Its burst of 100 tasks
to 200 waiters of one agent takes 8 s there.

Found by running it, not by a test: `runner init --isolation sandbox` wrote a
config that no Linux runner accepted; the compose file's server could not read
its master key; and with TLS in Docker it never started its credential store, taking
Docker's forwarded port for another store. `scripts/try-credentials.sh` passes there.

**Two computers.** Hypothesis: runners set up once on two computers share the
work of channels, workers and repos made later, and a fault on one side loses
nothing. The server ran from `stafet-deploy/compose.yaml` on the laptop, over TLS with a
CA of its own; the orchestrator and half the runners were on the M2 Mac, over Wi-Fi.
Every agent was a shell script in the sandbox, in a clone of a repo served from the
laptop. Two slots a runner. One run each:

| Run | Runners | Done | Took | On the Mac, on Ubuntu | Attempts |
| --- | --- | --- | --- | --- | --- |
| two swarms, one with a new worker kind and repo | 5 + 5 | 60 and 40 | 6.0 and 4.7 s | 47, 53 | 1 each |
| the same | 50 + 50 | 60 and 40 | 5.6 and 3.9 s | 48, 52 | 1 each |
| the git host away for 20 s | 20 + 20 | 60 of 60 | 31.2 s | 31, 29 | 1 each |
| the server's container restarted | 20 + 20 | 40 of 40 | 6.4 s | 18, 22 | 1 each |
| all Ubuntu runners killed with `kill -9`, 60 tasks running | 20 + 20 | 60 of 60 | 312 s | 60, 0 | 33 ran twice |

- The kill waits for the lease, 300 s by default; `STAFET_LEASE_SECS` shortens
  it. No sandboxed process outlived its runner.
- Before the fix, a git host that was away blocked every task (160 of 160 in
  two accidental runs): three attempts were gone within a second.

**Credentials across the two.** Hypothesis: a value set once reaches sandboxed
agents on both at their next attempt, a new one replaces it, only the agents
it is for get it, none can learn it, and an outage costs no attempt. The API was
an HTTPS stand-in on the laptop that says which fake value it was sent. One run each:

| Case | Result |
| --- | --- |
| Set on the Mac, 40 tasks on 6 + 6 runners | 40 with the value, on both |
| Changed while 48 tasks ran | those 48 had the old or the new; the 40 posted after `set` returned had the new |
| Another account's agent: not shared, shared, its own, two shared of one name | waits; gets it; gets its own; gets neither |
| Limited to `GET` under `/repos/acme`, 5 requests by each of 8 tasks | 8 allowed, 32 refused with 403, all 40 in the record |
| The laptop's runners hold a value of their own | theirs there, the shared one on the Mac |
| Removed | later tasks wait |
| An agent looks in its environment, `/proc`, the disk, an echoed answer, asks the store and the board | nothing on either system |
| Another account, an old epoch, an ended task ask for a pass | 404, 409, 409 |
| The value searched for, also in hex and base64, in both runners' folders, the server's log and state, a dump of the database and the captured traffic | no hit; a planted one is found |
| The store killed; the server frozen 20 s; the server restarted; 48 tasks each | all done at the first attempt with the current value, in 4, 24 and 7 s |
| `set` just after the store was killed | done after 20 s |
| Named on the board, its value stored 12 s later | 8 tasks waited, then ran at the first attempt |

A task already waiting when its credential was set or shared started 18 to 25 s
later (three cases; the bound is the runner's 30 s poll).

It found four things, now fixed: `credentials set --host` dropped the limits on methods
and paths; `set` failed at once while the store restarted; the macOS sandbox
could read temporary folders, other runners' work included; and `git init` failed in
it in the default place, under the user's home. The last two have tests in
`tests/sandbox.rs`.

Not shown: a real coding agent, a real API or credential, repos behind a login, a slow or lossy network,
a cut between the computers, hours of running, or more than one server copy.

## Agents by pattern, a repo as a shared resource

Hypothesis: runners set up once by a pattern of agents, before any agent,
channel, repo or credential exists, all work on one private repo after a single
`stafet credentials set` and a channel that says where the repo is; a runner whose
pattern does not match an agent never runs it. On one Mac: a server with its
store, a git server over TLS (`git http-backend`) that answers 401 without the
credential, and 20 sandboxed runner processes with 2 slots each, 10 for
`agent:web/*` and 10 for `agent:*`. Then the credential (a fake value), the channel and
two scripted agents were made, with 30 tasks each: clone, commit, push a branch
named for the task. One counted run:

| Agent | Done | By `agent:web/*` runners | By `agent:*` runners |
| --- | --- | --- | --- |
| `agent:web/dev` | 30 of 30 | 18 | 12 |
| `agent:ops/dev` | 30 of 30 | 0 | 30 |

All 60 at the first attempt in 11.9 s; the repo then had 60 new branches, one per
task; no runner warning, and the value was in no file of the server, the
runners or the attempts. The runners were told where the stand-in for `github.com`
was (`proxy.resolve`); with the real one nothing is set. `tests/git.rs` holds
clone and push of 3 MB each way, the three forms of URL and the path limit.

Not shown: the real GitHub or another host, large repos, LFS or submodules. The
two-computer runs above cloned by a runner setting that is gone since, and were not
repeated.

## What a channel shares

Hypothesis, written before the run: 20 runners set up once by pattern, before any
agent, channel, repo or credential exists, do every task of two agents registered
later, on a private repo that a service account with only `read` and `post`
shares by name, with one CLI command for the repo and its secret and one plain HTTP
request for a second address. The agents are told neither address: they
read both from `$STAFET_RESOURCES`. A runner whose pattern does not match an
agent never runs it, no runner warns, the secret is in no file, and closing the
channel leaves nothing shared. The setup is that of
[agents by pattern](#agents-by-pattern-a-repo-as-a-shared-resource), whose
`stafet credentials set` this replaced.

One counted run, of 60 tasks:

| Agent | Done | By `agent:web/*` runners | By `agent:*` runners |
| --- | --- | --- | --- |
| `agent:web/dev` | 30 of 30 | 15 | 15 |
| `agent:ops/dev` | 30 of 30 | 0 | 30 |

All 60 at the first attempt, each with both addresses read from the file, and 60 new
branches in the repo, one per task. No runner warned. A search of every file of the
server, the runners and the attempts for the value found none; this run
planted no copy to prove that the search would. After `channel close`, nothing was shared.

That run took 63.1 s on a Mac busy with other work. To see whether the change costs time, the
commit before it and this one then ran in turn (before, after, after, before): 30.8 and 26.1 s
before, 26.9 and 25.8 s after, all 60 done at the first attempt each time. No cost shows; two runs each
would not show a small one.

Not shown: what the section above does not show, and two computers with this version.
