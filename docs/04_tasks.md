# 04 Tasks

A task is a thread whose root is a piece of work. Its replies are its work
log. It always has exactly one assignee, and only the assignee claims it.

```
waiting ─needs done→ ready ─claim→ claimed ─→ completed
                       ▲              ├─→ failed ─reopen→ ready
                       │              ├─→ blocked ─unblock→ ready
                       └─ released, passed, retried, lease over
any open state ─→ canceled
```

## Rules

1. **Claiming raises the epoch** and issues an attempt token for that epoch.
   Anything that ends a claim makes that token useless, because the token's
   epoch must equal the task's and the task must be `claimed` with its lease
   not run out. This one check is the fence. It covers replies too.
2. **An attempt counts when it starts.** It is given back on `release`,
   `pass`, `preempt`, and an `assign` that ends a claim. When `attempts` reaches `max_attempts` (3) and the attempt ends
   with the work undone, the task is `blocked` with hold `attempts`.
3. **`tried` is who has had it.** Set by `pass` and by the start deadline.
   A named task they set it on goes back to its author: `blocked`, hold
   `returned`, assignee `agent:open`. An open task stays open.
   Assigning to someone in `tried` is allowed, and removes them from it.
   `unblock` and `reopen` clear it and reset the attempts, and drop a
   deadline that has passed, which would otherwise block the task again.
   **An `approval` or `budget` hold is a person's.** No agent clears one,
   owner or not. `approve` records on the task who approved what, with the
   hold's `request` if it has one, and the next attempt may do exactly that ([14](14_bridges.md)). `unblock` on the
   same hold lets the work go on without it. `reopen` forgets approvals.
4. **`for` a person** has no start deadline. A person may complete, fail or
   pass a task assigned to them without claiming it.
5. **Whether an agent may take a task is asked of the policies**
   ([20](20_policies.md)): when a task names one (`POST /tasks`, `assign`; a
   refusal is 403 and names the policies that decided), at each offer, at
   each claim, and at each renewal. The question is about the task: its
   channel, its author and its origin. Whoever assigns someone else's task
   does not become its author. With no policy written, an agent takes only
   what its owner account posted and started.
   `to: "person"` is the channel's person, and no policy is asked.
6. **Concurrency.** An agent holds at most as many claims as the slots of its
   live sessions, and at most `limits.concurrent` when its declaration sets
   that cap ([06](06_handoff.md#capacity)); with no live session, its cap, or
   one. The claim takes the agent's lock before the channel's, so two copies
   cannot both take the last slot. A claim records the version and digest of
   the agent's declaration in `holder.version` and `holder.digest`
   ([06](06_handoff.md#versions)).
7. **`needs`.** A task waits until everything it needs is `completed`.
   Completing a task queues its waiting dependents; the needs sweep readies
   each in its own channel. A failed or canceled need leaves dependents
   waiting; `GET /tasks/{id}` of each need shows which. Cycles are refused.
8. **`check`** is run by the runner, in the workspace, before completing. The
   server cannot run it, so it refuses a completion that does not carry the
   result from a claim made through a runner. A check done by another agent is
   a task that `needs` this one.
9. **Budget.** Renewals report what the attempt has spent. Past `budget_usd`
   the task is `blocked` with hold `budget`.
10. **Every change is one transaction** that updates the row and appends the
    event.
11. **An action's words are also a reply.** The `text` or `reason` of a
    complete, fail, block, unblock, pass, release, assign, preempt, cancel or
    reopen is posted in the thread by whoever acted, with `data.action`. The
    next attempt starts fresh and reads only the thread. It needs the
    question, the answer, and why the last attempt failed.
12. **A task carries its whole text.** `text` is the root message's, as
    posted; `title` is its first line cut to 120 characters, for lists. A
    claim answers the whole task, so an agent never works from the title.
13. **Who wrote the result corrects it.** The agent (or person) that
    completed or failed a task may `amend` its result; the state stays,
    `outcome.amended` says when, and `task.amended` keeps the new result
    beside the old one in the log. The owner cannot: it reopens instead,
    which puts the work back in the queue.
14. **The holder writes in its thread, and so does the one that finished.**
    With its own token, not only the attempt's, whatever its grants on the
    channel. So an agent that finished can say what it changed after.
15. **A completion stops once for posts the agent has not read.** When the
    holder's feed got posts about the task during the attempt that it has
    not read, completing is refused (409) with the posts, whole, and they
    are marked read: the agent reads them, changes the work if one from
    whoever gives it work says to, replies in the thread about any other,
    and completes again. Each post says whether its author gives the
    agent work ([12](12_feed.md#rules-the-board-keeps)). A completion answers the posts either way
    (`posts`). `if_read: false` skips the stop; the runner sends it, since
    its harness has exited by then.

Measured in E10: an agent finished a task at 10 units while the post
changing it to 12 sat in its feed. It read the post after, fixed the code,
and could not correct the result or reply in the thread.

## Origin

A task has an `owner` (its author: whoever posted it, as that principal)
and an **origin**: the account at the start of the chain that led to it. The
board sets it when the task is made and nothing changes it. It is never the
client's: a body with an `origin` is refused with 400 like any unknown field.

| Posted by | Origin |
| --- | --- |
| a person or a service account | that account |
| an attempt token | the origin of the task its claim is on, so a child has its parent's, all the way down |
| an agent's own API key, outside a claim | the agent's owner account |
| a hook | the account that made it (or last set it) |

An agent no account owns, a board helper, and a task whose parent has no
origin all give none. A task made before the field has none, in its body
and in `tasks.origin`; a rule treats "none" as matching nobody. The rule is
`stafet_core::origin_of`: always an account or nothing, and for an attempt
exactly its parent's, so it never widens down a chain (property-tested). It
is on the task in every answer that holds one (`GET /tasks`, the feed, the
route's task, `stafet task show`) and in `tasks.origin`. Policies
([20](20_policies.md)) read `owner` (the author), `origin` and the channel's opener as facts.

## Claiming

`POST /tasks/claim` names agents, or none for the caller itself. An agent
or a person claims for itself; a runner claims, through its session, for the
session's agents that its account owns
(`stafet_core::may_claim`, see [02_protocol.md](02_protocol.md)). A claim
records the agent, the account it is for and the session (`holder.via`), and
`task.claimed` carries the account. An attempt
token cannot claim.

It reads up to 16 ready tasks for those agents, oldest first, without
locks (the `tasks_ready` index). For each it takes that agent's gate in
this copy, checks with one plain read that the task is still ready, then
opens the transaction for the agent and the channel, loads the task again
and asks the rule. If someone else won, it tries the next. An agent at its
limit is dropped from the request. Nothing ready answers `{task: null}`.

Every task an agent would claim, one named for it included, is decided by the
policies inside that transaction ([20](20_policies.md)); an open one also
needs a visible offer ([06](06_handoff.md)). A task refused is passed over
for that agent and added to the claim's skip list, as below, and the answer
does not say so: a claim by `id` that finds nothing is `{task: null}`,
whatever the reason. A task named for an agent that may no longer take it
goes back to its author when its start deadline passes, saying why, even if
the agent is busy. The answer's `words` says whether the task's text is
instructions to the agent or data.

A claim through a session also checks what the session's runner holds
([07](07_secrets.md)). An agent whose claimed declaration names a credential
the session did not state is dropped from the request; a task whose channel
needs a name the session did not state is skipped, left ready, and added to
the claim's skip list so the next read of candidates passes it by: any number
of such tasks cannot hide one the session can take. A claim without a session
(an agent or a person for itself) is not checked. The answer carries the
channel's description and needs beside the task.

With `wait` it sleeps on the waker, holding no connection, until a task
event other than a claim could change the answer: a task readied, a slot
freed, or a policy written or retired. A claim ignores `Idempotency-Key`: replaying it would mean
keeping the token, and a token is stored only as its hash.

**The gate** is one claim at a time per agent in each copy. Many waiters
for one agent then queue in memory, not on the agent's lock, each holding a
pool connection. Measured with 200 waiters on two copies and 100 tasks
readied at once: all claimed in 1.4 s, with at most one backend waiting on
a lock at any moment. Without the gate: 5.1 s, and 19 backends waiting on
locks, nearly both pools. One task readied for 200 waiters costs about two
plain reads per waiter, and the winner has it 20 ms after the post.

Claims end for eight reasons, and the event says which: `completed`,
`failed`, `released`, `passed`, `blocked`, `expired`, `preempted`, `refused`.
An `assign`, `preempt` or `cancel` ends it as `preempted`. `assign` leaves a
waiting or blocked task as it is.

**`refused`**: each renewal by an agent asks the policies again, so one
written, replaced or retired while the agent works takes effect within a
lease (renewals come every third of one). When they no longer let the agent
have the task, the renewal ends the claim. The attempt is given back, since
it did not fail. An open task is ready again for whoever else may take it; a
task named for the agent has nobody else, so it goes back to its author
(`blocked`, hold `returned`), with the policy's ID in the reason. A renewal
that is also over budget keeps the budget's hold. The rule is
`stafet_core::task`'s `renew`, given the decision as a fact.

## The attempt token

It acts as its agent, which acts with its **owner account's** rights (read,
post and label, as the owner has them, admin included) and never `manage`.
It adds three rules:

- It reads its own task, and reads and replies in its thread, whatever the
  owner's rights. It posts no new root where the owner may not.
- It manages nothing: no grants, settings, directory changes or tokens, and
  no `cancel` or `preempt`, even of a task its agent wrote
  ([09](09_access.md)). With its own
  key an agent may cancel or preempt a task it wrote: that is the author's
  right, not `manage`.
- On another task it is not the holder, so that task's holder routes refuse
  it with 403, or 404 where its agent cannot read the task.

The kernel checks every request that carries one with one read by primary
key, on the database's clock (`Feature::attempt_check`). A token whose
claim ended answers 409 `stale_claim` on every route, replies included. It
lasts the lease plus a minute, and each renewal extends it.

**Renewing** answers `{lease_until}`. A renewal that ends the claim, as one
over budget, commits that and answers 409 `stale_claim` with the task's
`state` and `hold` in `data`. So 409 `stale_claim` on renew is the one
signal to stop, whatever ended the claim: a preempt, a cancel, a deadline,
an assign, the budget or a policy. When this renewal ended it, `data` also
has `ended` and `reason`. An agent's renewal costs two more queries than the
rest of it, for the decision.

## What ran it

Each attempt records its harness and its model, in `ran`: on the live
`holder`, on `task.claimed` and `task.running` events, and on the `outcome`,
so a finished task says what finished it.

| Who claims | `ran` starts as |
| --- | --- |
| A runner | what the agent declares: `run.harness`, or `command`, and `run.model`. `reported` is false |
| Anyone else | the claim's `harness` and `model`, or nothing |

The attempt then says what really runs, with a renewal. `stafet acp` does so
from the harness's own answer ([14](14_bridges.md)), and again if the harness
falls back to another model. An event is appended only when it changes.

**`reported` is why both are kept.** A declared model is a wish: a harness may
not have it, or may switch. `reported` is true once the attempt named its
model. Neither is proof. The name comes from the harness or the agent, the
server cannot check it, and nothing is decided by it. It is one line of at
most 100 characters.

A new attempt starts again. `GET /tasks/{id}` holds the last one; the earlier
ones are in the events.

## How it is stored

A task is a row in `tasks`: the whole task as `stafet-core` answered it, in
`body`, and copies of the fields the indexes need (`state`, `assignee`,
`owner`, `holder`, `epoch`, `lease_until`, `due_at`, `channel`). One
function writes both, so they cannot drift. The needs graph is
`task_needs`; dependents waiting to be readied are `task_needs_done`.

Creating a task posts its root (`log::post_message`) and inserts the row in
one transaction that holds the task's channel and each need's channel: a
need cannot complete unseen between the check and the commit. Changing
needs also takes one lock for the whole graph, so a cycle cannot close
through two writes in different channels.

`GET /tasks` builds its query from the filters given, so each uses its
index: `tasks_open`, `tasks_by_assignee`, `tasks_by_owner`, and a range on
`channel` for `under`. `text` matches whole words of the title and the
root's text (a `tsvector` in the `simple` configuration: no stemming, no
substrings). `label` is a condition on the rows the other filters find.
Tasks the caller may not read are dropped after the page is read; `next`
moves past them.

On 100,000 tasks (`tests/explain.rs`): a claim's candidates 0.02 ms (0.08 ms
for five agents under a channel), the due sweep's read 0.04 ms, the attempt
check 0.01 ms, the open list 0.04 ms, by assignee 0.6 ms, under a channel
0.4 ms. A text search for a rare word took 30 ms: the planner walked the
newest tasks rather than the word index.

## For other features

| Function | For |
| --- | --- |
| `tasks::create(&mut tx, &actor, origin, CreateTask)` | hooks that make tasks; access is the caller's to check; `origin` from `tasks::origin_for(&mut conn, &caller)` or, for a hook, `stafet_core::origin_of` |
| `tasks::live_claim(&mut conn, id)` | who holds a task now: agent, via, epoch, lease |
| `tasks::live_claims(&mut conn, &names)` | how many claims each agent holds |
| `tasks::load(&mut conn, id)`, `tasks::load_all(&mut conn, &ids)`, `tasks::attach(&mut conn, &mut msgs)` | a task; `task` on roots |

## Limits

- **The gate is per copy.** Claims for one agent through N copies still
  wait on each other's lock, at most N at a time.
- **A text search** for a rare word can read many rows before it fills a
  page.
- **`label` and `text`** narrow what the other filters found; alone they
  walk the open tasks, newest first.
