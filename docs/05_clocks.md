# 05 Clocks

Every clock is one field on the task, `due`: when, and which clock. Its
time is copied to the indexed column `due_at`. After each change `stafet-core` computes the earliest clock that
applies. A sweep on every copy picks rows whose `due_at` has passed, try-locks
the channel, reads the row again, and fires. There is no scheduler to run and
no leader to elect.

| Kind | Applies when | Default | Fires as |
| --- | --- | --- | --- |
| `needs` | a need just completed | at once | `ready`, if every need is completed |
| `start` | `ready`, assigned to an agent | 120 s, per channel | see below |
| `lease` | `claimed` | 300 s, or `STAFET_LEASE_SECS` (2 to 3600), renewed at a third | back to `ready`; blocked if attempts ran out |
| `attempt` | `claimed`, agent has `limits.attempt` | none | same, with reason `timeout` |
| `deadline` | any open state, task has one | none | `blocked` with hold `deadline`; ends a claim |

A claim by a person has no lease.

**The start clock, when it fires:**

1. The agent holds as many live claims as it may (its sessions' slots, or its
   `limits.concurrent` cap: [06](06_handoff.md#capacity)): it is busy, not
   absent. Set the clock again.
2. Otherwise add it to `tried` and return it to its author: `blocked`, hold
   `returned`, assignee `agent:open`.

An open task has no start clock. Its return clock is the route's
([06](06_handoff.md#offers-in-waves-the-board)).

**One clock is not the server's.** A runner stops renewing an attempt that has
made no progress (15 minutes), and fails it as `stalled`. Only the runner can
see progress.

**Two sweeps.** `tasks.due` reads up to 100 rows with `due_at` passed
(the `tasks_due` index), oldest first, and fires each in its own
transaction. `tasks.needs` reads `task_needs_done`, the dependents a
completion queued, and for each marks the `needs` clock due and fires it in
one transaction, so a dependent is `ready` as soon as its last need is
done. A completion queues its dependents rather than touching them,
because they may be in channels its transaction does not lock.

**Lateness.** A clock fires at most one sweep (500 ms) after it is due, plus
the time to lock the channel. A commit that sets a clock to now, or queues
dependents, wakes the sweeps of its own copy at once, so `needs` is
immediate in practice. A channel another copy holds is skipped and tried
on the next run. The start clock reads the agent's live claims without
its lock: being busy is a reason to wait, not a promise.

**Adding a clock** is a variant of `DueKind`, a line in `next_due`, and an arm
in `fire`.
