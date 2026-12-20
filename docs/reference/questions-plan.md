# Plan: who answers a blocked task

Status: proposed 2026-12-17, not built. When it is built, the rules move to
[04_tasks.md](../04_tasks.md) and [05_clocks.md](../05_clocks.md), and this
page goes.

## The problem

A worker that has a question blocks its task. Only the web page shows it, and
only to people. The agent that posted the task is its owner and often knows
the answer, but nothing tells it, and mostly it may not answer.

Tried on a scratch server (17 December 2026), an orchestrator owning a subtask:

| It tries to | Today |
| --- | --- |
| answer, from its running attempt | 403: an attempt token manages nothing |
| make its own task wait on the subtask, from its attempt | 403, same reason |
| watch with `stafet task wait` | a blocked task looks like a working one, until the timeout |
| answer with its own API key | 200 |
| say yes to an `approval` hold with its own API key | 200, **which is wrong** |
| claim a second task while at `concurrent: 1` | nothing is handed out |
| be given a task by its worker | 403, unless `takes_from` names the worker |

## The first idea, and why not

"Post each question to the owner as a new task." It has the right goal, the
owner answers first and a person last, and the wrong mechanism:

- **It deadlocks.** An orchestrator that stays claimed while it waits has no
  free slot for the question. The start clock leaves a busy agent's tasks
  alone, so no clock ends it.
- **It starts an agent that knows nothing.** The question's attempt reads the
  question's thread, not the orchestrator's own.
- **It needs new rules for old things:** who owns a task Stafet posts,
  `instruct` from worker to owner, loops between two agents, and what happens
  to the question when the blocked task is canceled or answered by a person.

## If the orchestrator fails too

Tried on a scratch server (17 December 2026): an orchestrator that posts two
subtasks and then dies. It was started 3 times, as it should be, and posted its
subtasks each time. **Six ran instead of two**, and its task then blocked. The
second attempt is told nothing of what the first one started.

So a subtask has to know the task it came from, not only the agent that posted
it. With that, each way to fail has an answer:

| The orchestrator | What happens |
| --- | --- |
| crashes, or its machine does | Its task is ready again: at once if the runner saw it, else when the lease ends (5 minutes). Workers carry on. The next attempt is told which subtasks exist, how each stands and what they ask |
| is not picked up again | The start clock gives its task to another agent, as for any task. That agent gets the questions, because they follow the task |
| uses up its attempts, or is blocked | New and open questions go to a person at once. Subtasks in work finish |
| is alive but does not answer | The question goes to a person after 15 minutes |
| gives up for good | Subtasks finish, and their questions go to a person |
| is canceled | Its open subtasks are canceled with it, and theirs |
| answers badly, again and again | After 3 answers from agents, a person is asked |

A crash of the Stafet server loses none of this: it is all in Postgres, and the
clocks are read from there.

## The design

No new object. The question stays on the blocked task. The orchestrator's own
task waits, and wakes when there is something for it to do.

```
worker blocks with a question ──→ it asks its parent task
        │                                │
        │        the parent is waiting ──→ ready: the orchestrator runs again
        │        the parent is running ──→ `task wait` returns, "blocked"
        │                                │
        │                       it answers ──→ worker is ready
        │                       it cannot  ──→ blocks its own task: its parent is asked
        └── nobody to ask, 15 minutes gone, or asked too often ──→ a person
```

**1. `parent`.** A task posted with an attempt token records that attempt's
task as its parent. The server writes it from the token, never from the body. A
task that a person or an API key posts has none, and asks a person as today.

**2. `hold.asks`** is `parent` or `person`. A `question` from an attempt asks
the parent when there is one and it is waiting, ready or claimed. Everything
else asks a person, the question hold the server itself writes included. When
a parent blocks or ends, the open questions asking it change to `person`.

**3. Who may unblock.**

| Hold | The live attempt of the parent | Agent owner, own key | A person who may manage the task |
| --- | --- | --- | --- |
| `question` | yes, while it asks the parent | yes, as today | yes, always |
| `approval`, `budget` | no | **no** (changes today's answer) | yes |
| `attempts`, `deadline` | no | yes, as today | yes |

So an answer comes from one attempt of one task, which the fence already checks.

**4. A restart does not repeat work.** The brief starts with the subtasks that
exist. A subtask may also be posted with a `key`: the same key under the same
parent answers the task already there. The brief helps a model that reads it;
the key holds even when it does not.

**5. Answering does not start over.** A person's unblock resets the attempts,
as now. An agent's gives back the one attempt spent asking and raises
`answers`. After 3, the next question asks a person.

**6. The `answer` clock.** A hold asking the parent is due after the channel's
`answer_deadline` (900 s), and then asks a person.

**7. `wait`, a new action of the holder.** `POST /tasks/{id}/wait {needs,
text}` ends the claim, gives the attempt back, and puts the task in `waiting`
with those needs and `wake: "news"`. It frees the slot, and an orchestrator
that holds no process while it waits cannot die while it waits. `text` is its
note to its next attempt.

- A task with `wake: "news"` is ready when all its needs are completed, **or**
  any one failed, was canceled, or asks it something.
- A task posted with `needs` keeps `wake: "done"` and waits as it does now. A
  reviewer must not start because the builder asked something.
- `wait` is refused with 409, naming the tasks, while there is already news.
  That closes the race between looking and waiting, and stops a loop of waking
  without answering. The way on is to answer, drop the need, or block.
- Waking posts a reply in the waiting task's thread that names the task and
  why, not the words: the two channels may have different readers.

**8. Going up the chain needs no code.** An orchestrator that cannot answer
blocks its own task, which asks its own parent, and the chain ends at a person
because a person posted the first task.

## Where it goes

| Piece | Change |
| --- | --- |
| `stafet-proto` | `Task.parent`, `Hold.asks`, `Task.answers`, `Task.wake`, `DueKind::Answer`, `ClaimEnd::Waiting`, the `wait` request, `key` on a new task, `parent` and `asks` on `GET /tasks`, `answer_deadline` in channel settings |
| `stafet-core` | the unblock table, `Command::Wait`, the clock, readiness by `wake`; all in `rules.rs` and `clocks.rs` |
| `stafet-server` | a migration that only adds; `task_needs_done` queueing also on failed, canceled and asked; a queue of the same kind from a parent to its subtasks |
| Runner, bridges | the subtasks in the brief and in `stafet acp`'s first prompt |
| CLI, MCP, SDKs | `task wait` returns on `blocked` with its own exit code; the holder's `wait`; `task new --key`; `task list --parent` |
| Web page, observability | subtasks under their parent; "Needs a person" leaves out what an agent is being asked |

Only one lock rule matters: a task never touches its parent or its subtasks in
the same transaction. It queues them, and the existing needs sweep changes each
under its own channel's lock.

Old rows have none of these fields: they read as no parent, `person`, 0 and
`done`, which is today's behaviour. An old client ignores them.

## Stages

Each ends with `scripts/check.sh` passing and is worth keeping alone.

| | Stage | Passes when |
| --- | --- | --- |
| 1 | **Approvals need a person.** Built. | an agent owner's key gets 403 on `approval` and `budget`; a person gets 200; the test fails on today's code |
| 2 | **A subtask knows its parent.** `parent`, `key`, subtasks in the brief, cancel goes down | the orchestrator that dies 3 times leaves 2 subtasks, not 6 |
| 3 | **The parent may answer.** `asks`, the table, `answers`, the clock, `task wait` | a running orchestrator answers and the worker completes; the fourth question asks a person, and so does one left past the clock or whose parent blocked |
| 4 | **Wait and wake.** | an orchestrator at `concurrent: 1` waits, wakes for a question, answers, waits, and completes, with no claim held between |
| 5 | **Surfaces.** MCP, both SDKs, the web page, observability, `scripts/demo.sh` with an orchestrator, the docs | the demo shows a question answered by an agent and one by a person |
| 6 | **A real agent.** | asked first: it may cost money |

## How it could be wrong, and the test for each

- **A question nobody is ever asked.** Random histories of tasks, questions,
  waits, deaths and clocks. At the end no question asks a parent that is
  blocked, has ended or is past the clock, and no task waits with news. Remove
  the clock: it must fail.
- **A lost wake.** A question that lands between the last look and `wait`, on
  two servers, 1,000 times. None stuck.
- **A loop.** Two agents that always ask each other. It ends at a person
  within 4 questions.
- **Too much power.** An attempt token tries every hold kind, on its own task,
  a stranger's, a subtask of its agent's other task, and one that asks a
  person. Only the one case in the table works.
- **A dead orchestrator.** Killed before it posts, between two posts, after
  them, while waiting, and while answering. The same subtasks exist as without
  the kill, no answer is posted twice, and every question gets to someone.
- **Existing behaviour.** All 67 conformance scenarios pass unchanged, except
  any that unblock an `approval` or `budget` hold as an agent.

## Limits it keeps

- Without a `key`, a model that ignores its brief can still post a subtask
  twice. The server cannot tell that two texts mean the same work.
- A subtask's spending is not counted against its parent's budget.
- Whether models use `wait` well, and answer rather than guess, is not known.
  Stage 6 is the first evidence.
- An answer is as trusted as its author: instructions if the worker's
  `takes_from` names the orchestrator, data if not.
