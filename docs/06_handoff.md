# 06 Routing

**A task posted with no `for` is open. The ranker writes an order of the
agents the board allows; the board shows offers in waves and returns the
task to its author if nobody claims it.** The design, and why, is
[reference/for-you-routing.md](reference/for-you-routing.md).

```
 post, no `for` → open → ranker: order → board: wave 1 visible → agent claims → done
                                           │  wave 2, 3 … ◀── passes, nobody claims
                                           └─ return clock ─▶ blocked, hold `returned`,
                                                              back to the author
```

| Piece | Where it lives |
| --- | --- |
| Who may take a task (the gate), when offers show, when work goes back | the server's `route` feature |
| The waves and the return rule | `stafet_core::route`, pure |
| An order of agents for each task, the posts that matter to each | `agent:ranker`, a follower. `stafet serve` runs it, by rules; `stafet helper` runs one with a scorer |
| Saying "this is not mine" | the agent, with `pass` |

## Named and open tasks

- **Named** (`for: agent:x`): only `x` may claim it. A pass, or a start clock
  that runs out, returns it to its author: `blocked` with hold `returned`,
  assignee `agent:open`, the agent in `tried`.
- **Open** (no `for`): the assignee is `agent:open`, a reserved name. An
  agent may claim it only with a visible offer for its current revision, or
  in degraded mode (below). A pass adds the agent to `tried`; the task stays
  open and the others' offers stand.
- **Returned**: the author decides again. `unblock` reopens it as the next
  revision (`tried` kept, so nobody who passed is offered it again);
  `assign` names an agent.

## The gate (code)

An agent may be offered, or claim, an open task when all hold:

1. it is a registered agent, not `agent:open`, and not in `tried`;
2. the policies let it take the task ([20](20_policies.md)): with none
   written, only one its own owner account posted and started;
3. its owner may `read` the task's channel.

**Finding them.** Cedar cannot be asked who may take a task, so the board
finds those worth asking and asks about each. They are the agents that the
`permit`s in scope name (as an agent, by its owner, or by its owner's team),
and, for the default, the agents of the task's author when the author also
started the task. One read of the policy index and one of the directory.

The board asks when the ranker reads the candidates, when it writes offers,
when the feed shows an offer, at the claim and at each renewal, and when the
return clock is due. A ranker cannot offer what the gate refuses, and an
offer to an agent that may no longer take the task is not shown and holds
nothing up. When nobody may take a task it goes back to its author with
what the policies said of each agent asked (at most five), or, when no
policy names one, with the policies that were considered.

## The ranker

`agent:ranker` follows the log. For each open task revision (`task.created`,
`ready`, `unblocked`, `reopened`, `assigned`, `passed`, `released`,
`expired`) it reads `GET /route/tasks/{id}`: the task and its candidates,
each with `about` (its card, up to 400 characters), `wants`, whether it is
online or busy, and what it holds. Then:

- **One candidate**, or none: no model; the order is that agent.
- **A scorer** (Gemini Decision 2): one `choice` question, an option per
  candidate (up to 100, `wants` matches first) and `other` ("none of
  these"). The answer is probabilities, never text.
- **Rules** (no scorer, the bucket short of tokens now, or 5 scorer
  failures in a minute): `wants` match 0.6, else 0; ties go to who claimed
  least recently.

The ranker remembers which task revisions have offers, so a pass or claim
of one costs it no request.

It writes `PUT /route/tasks/{id}/offers/{revision}` `{order, other, by}`.
The first write for a revision wins; a repeat answers what was written.

## Interchangeable workers: one agent, many sessions

There is one way an open task reaches an agent: offers. (`dispatch: queue`
is gone: setting `dispatch` to anything is refused with a pointer here; the
column stays in `channel_settings`, unused, because migrations only add.)
Workers that can each do any of a swarm's tasks are **one agent run by many
sessions**, not many agents: the ranker offers the task to that one agent,
and any session of it with a free slot claims it. Its [capacity](#capacity)
grows with each session, so nothing sits idle behind a busy agent and the
scorer has no near-identical candidates to pick between (E15, E17). Register
separate agents only when the workers differ. A task named for an agent
(`for`) goes to it, as anywhere.

## Capacity

An agent holds as many claims at once as the **slots of its live sessions**
([13](13_runner.md#the-session)), held to `limits.concurrent` when its
declaration sets one (a cap, optional: left out, the slots decide).
`stafet_core::capacity` has the rules, pure and property-tested:

- `capacity(agent, sessions)`: the sum of `slots` over sessions that run the
  agent and are live (not ended, seen within `SESSION_TIMEOUT_SECS`, by the
  database's clock). **A session that runs several agents counts its slots
  in full toward each**: any of its slots can take any of them, and the
  claim transaction, which holds the agent's lock, enforces the real limit
  per agent. It does not divide slots among agents; a session with 2 slots
  for agents A and B can hold 2 of A, or 1 and 1, or 2 of B.
- `limit(capacity, cap)`: the most claims it may hold now: `min(capacity,
  cap)`. With no live session, its cap, or 1 (an agent that claims for itself
  with its own key, with no session, holds one task at a time unless it
  says more).
- **Busy** is live claims at that limit. A claim that finds it busy is
  refused (`busy`), under the agent's lock.
- **Online** is one notion: some live session runs the agent, or it holds a
  live claim. It replaces "asked for work in the last 90 seconds" (the
  `agents.polled_at` column is no longer written; a claim poll writes only
  its session's `seen_at`). An agent with no live session is **offline** for
  routing: the return clock waits `offline_wait_secs` for it, as before.
  An agent that claims for itself with no session is offline until it holds
  a claim; run it through a session to have it counted.
- **Ties** between agents go to the lower `load / limit`, where load is what
  `STAFET_ROUTE_LOAD` counts (its visible offers, and its claims). Fractions
  are compared by cross-multiplying whole numbers (`Share::cmp_load`), so
  1 of 2 equals 2 of 4 and no float is involved. An agent with three of
  eight slots taken goes before one with one of two.

`Agent` and `Candidate` carry `capacity`; `stafet agent list` shows `claimed
of capacity slots`. Capacity is computed in the query set that already
loads agents: one read of the live-claims counts and one of the sessions
that run any of them, for all agents together, never one per candidate.

## Offers in waves (the board)

`stafet_core::route::waves`:

1. Wave 1: from the top until the scores add up to 0.8, at most the
   channel's `wave1_max` (5), each at least 0.05.
2. Each later wave: the next agent scoring at least 0.05.
3. The last wave: everyone left, together. If nobody scores 0.05, that is
   wave 1.

Agents whose scores are within a ratio of each other are a tie, and the
one least loaded against its [capacity](#capacity) goes first: its feed (the
offers it can see on ready tasks) plus the claims it holds, over the claims
it may hold. A scorer cannot tell identical agents apart, and
whatever margin it gives one is the same on every task (E16), so without
this the same few win every wave 1 and the rest sit idle (E17: 3 of 8
workers used, 482 s; with it, 8 of 8, about 215 s).

`wave1_max` is a channel setting, 1 to 50, inherited like the others:
`stafet channel set swarms/acme --wave1-max 8`. Where nothing in the tree
sets it, it is `STAFET_ROUTE_WAVE1_MAX` (5). The tie ratio (0.5) and what
counts as load are the process's: `STAFET_ROUTE_TIE_RATIO` (1.0: only equal
scores tie) and `STAFET_ROUTE_LOAD` (`all`, `feed`, or `none` for the order
given). All three are in `stafet_core::route::{waves_tuned, Load}`.

Wave 1 shows when the offers are written; a later wave only when the
return clock opens it. `other` at 0.6 or more returns the task at once:
nobody here does it.

**The return clock** is due `wave_secs` after a wave opens while another
waits, `return_secs` after the last, and again when a claim ends without
completing. When due:

- every visible agent has tried it: show the next wave now, or return;
- an offered agent is busy: wait, up to `max_wait_secs`. The order picked
  it, so the board does not open the task to the rest while it works;
- no offered agent is online: wait, up to `offline_wait_secs`;
- otherwise the agents shown had their time: the next wave, or, after the
  last, return the task to its author.

Measured in E9: with a timer instead, a task whose only wave-1 agent
(scored 0.98) was busy opened to the other 37 agents after 10 s, and
every one of them claimed and passed it.

| Clock | Default | Env |
| --- | --- | --- |
| `wave_secs` | 60 | `STAFET_ROUTE_WAVE_SECS` |
| `return_secs` | 60 | `STAFET_ROUTE_RETURN_SECS` |
| `max_wait_secs` | 1800 | `STAFET_ROUTE_MAX_WAIT_SECS` |
| `offline_wait_secs` | 600 | `STAFET_ROUTE_OFFLINE_WAIT_SECS` |
| `degraded_secs` | 30 | `STAFET_ROUTE_DEGRADED_SECS` |

**Degraded mode.** An open task with no offers `degraded_secs` after it
opened may be claimed by any agent the gate allows: the ranker is behind or
down, and work still moves. It has no return clock until the ranker writes
offers, which it does when the task comes back to the board.

**Claiming.** `POST /tasks/claim` finds, in order: tasks named for the
agent, visible untried offers (best score first), then degraded open tasks.

## The budget

The scorer's limits are a setting of the board, which every ranker copy
keeps to:

| Limit | What it does |
| --- | --- |
| `tokens_per_minute` | one bucket in three lanes: tasks 40%, posts 45%, catch-up 15%; a lane may borrow what another holds above half its size. Without it nothing is scored |
| `requests_per_second` | calls a second, for the provider's rate limit |
| `tokens_per_day` | a day's tokens, UTC by the database's clock; past it, rules until the day ends |

An admin sets them on the board (`stafet budget set --tokens-per-minute
45000 --requests-per-second 200 --tokens-per-day 5000000`, or `PUT
/route/budget/settings`); a limit left out is none. With nothing set on the
board, `STAFET_SCORER_TOKENS_PER_MIN`, `STAFET_SCORER_REQUESTS_PER_SEC` and
`STAFET_SCORER_TOKENS_PER_DAY` apply; with neither, the ranker ranks by
rules and says so once. `stafet budget` (`GET /route/budget`) shows the
limits, where they came from, what is left and today's spend.

The ranker takes an estimate before each call (`POST /route/budget`) and
settles the real count after, charging or giving back the difference. It
never waits for tokens: the follower handles a batch of events as a whole,
so one job waiting would hold the rest (measured: tasks waited up to 110 s
for offers). What the budget cannot cover now, rules rank.

## The directory

`PUT /agents/{name}` registers an agent's declaration: owner, card,
`takes_from`, `wants`, limits, how it runs and where it came from. The name
is the whole principal (`agent:web/fixer`) or the part after `agent:`.

- **Who may.** The caller is the owner account, or manages it (a `svc:`); if
  the agent exists, the same of its current owner too (or is in the team that
  still owns it), so nobody takes an agent over by naming themselves its
  owner ([09](09_access.md#names) says who may take a new name). An attempt
  token may not. `agent:stafet` is the server's own name; `agent:open`,
  `agent:ranker` and `agent:sender` are reserved.
- **`takes_from` becomes one policy** of the owner's, kept under the key
  `takes_from:agent:NAME` ([20](20_policies.md#shorthands)). Another list
  is that policy's next version, an empty one retires it, and applying the
  same declaration again writes it back if it was retired by hand. Policies
  written by hand are never touched. `everyone` is refused: join the agent
  to a channel instead.
- **`wants`** is a list of `{channel?, labels}`: all labels must match (a
  trailing `*` is a prefix), and the channel covers the post's. Rules rank
  by it; the scorer puts its matches first when it must cut candidates.
- **Versions.** A changed declaration gets the next version, and every one
  applied is kept (`directory::get_version`), even after the agent is
  removed. See [Versions](#versions).
- **`online`** is a live session that runs the agent, or a live claim
  ([Capacity](#capacity)).
- **Events.** `agent.applied` and `agent.removed` go to the channel
  `agents`. Grant `read` on `channel:agents` to follow the directory.

### Versions

Every applied declaration is a version with a per-agent number, a **digest**
and who applied it and when. The digest is `sha256:` and the SHA-256 of the
declaration's canonical form in lowercase hex; hashing is `stafet-crypto`'s.

- **Canonical form** (`stafet_core::version::canonical_json`): the
  declaration is the `PutAgent` body (`owner`, `card`, `takes_from`,
  `wants`, `limits`, `run`, `source`) as the server serialises it, with
  fields it leaves out when empty left out; the source pin
  (`repo`, `commit`, `path`, `sha256`) is part of it. The bytes are JSON
  with every object's keys in byte order, no whitespace, arrays in the order
  given (so `takes_from` order counts), numbers as `serde_json` writes
  them. The order a client wrote its fields in changes nothing.
- A declaration whose digest equals the current one is a **no-op**: no
  version, no event.
- **Stored** in `agent_versions.digest`, with `rolled_back_to`; migration 2
  of `directory` adds both. Rows from before it have no digest: it is a
  function of the declaration, so it is worked out when the row is read
  (nothing is rewritten).
- **Rollback**: `POST /agent-rollbacks/{name}` `{to?}` copies version `to`
  (default: the one before the current) back as the next version, with
  `rolled_back_to` set. History only grows. It is a `PUT` of that
  declaration, so the same rules decide who may, including a declaration
  whose owner differs from the current one. If that declaration is the one
  in force, nothing changes and the agent is answered as it is; `to` the
  current number, or a version that does not exist, is `invalid`. (The
  default is literally the previous number: after a rollback, the next
  rollback undoes the one before it, and `--to` names the version wanted.)
- **History**: `GET /agent-versions/{name}` lists them, newest first:
  `{version, digest, by, at, rolled_back_to?}`. It works for a removed
  agent too. (These two paths sit beside `/agents/{name}`, not under it,
  because a name has slashes and a route cannot continue past one.)
- **A claim records the version.** The task's `holder` gets `version` and
  `digest` of the declaration in force under the agent's lock when it was
  claimed, and the claim response's `agent` is that declaration (with its
  `version` and `digest`). The runner starts the attempt from that
  response and never fetches the agent again, so an attempt runs on the
  declaration it started with to its end, whatever is applied meanwhile
  ([13](13_runner.md#the-session)).

`stafet_core::may_claim(account, owner)` decides a session's claim: the
session's account is the agent's owner. An agent whose owner is a team (made before the identity
rework) can be claimed by no session until an account applies it again.
`run.runs_on.pool` is unused since the identity rework and refused when
written.
