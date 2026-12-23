# 20 Policies

Which agent may take which task, decided by Cedar rules: versioned rows,
found by the channel path they name. The board asks at each offer, each
claim and each lease renewal, and whenever a task names an agent. The same
decision says whether a message's words are instructions to an agent or
data. The code is `stafet-server/src/policies/`, over the pure crate
`stafet-policy` ([reference](reference/policy-crate.md)).

**With no policy written**, an agent takes the tasks its own owner account
posted and started (author and origin), and nothing else. That rule is a
policy too, `builtin:own`, so a `forbid` beats it. Everything wider is a
`permit` the agent's owner writes, by hand or by a [shorthand](#shorthands).
Any `forbid` that matches wins over every `permit`.

What follows from that:

- A task written by another agent of the same owner, or by the agent itself,
  is not covered by the default: it needs `takes_from` or a join.
- A hook listed in `takes_from` gives its tasks as data, until an `obey`
  permit matches ([below](#instructions-or-data)).
- A joined agent takes from anyone who can post in the channel or below.
- An `instruct` grant written by hand before policies is not converted
  ([Boards from before](#boards-from-before)).
- An agent owned by a team takes nothing until an account applies it.

## What a policy is

One `permit` or `forbid` in [Cedar](https://www.cedarpolicy.com), for the
action `take` (may the agent take the task) or `obey` (may it treat a hook's
words as instructions). The schema, what the crate refuses (`like`, extension
functions, slots, more than one policy per source, a source over 16 KiB) and
the built-in templates are in
[reference/policy-crate.md](reference/policy-crate.md); this page does not
repeat them. Two things in a policy's head decide where it is stored:

- `resource in Channel::"payments"` names a **path**. The policy applies to
  every task in `payments` and below, by whole segments: `payments/refunds`
  yes, `payments-eu` no. With no `in`, it applies everywhere.
- `principal == Agent::"x"`, `principal in User::"x"`, `Svc::"x"` or
  `Team::"x"` names **whom** it is about. A `forbid` may leave it open.

## Who may write what

Only a person or a service account writes a policy. An agent, whether it
signs in with its key or holds an attempt token, is refused (403) before
anything else is looked at: what an agent may take is not the agent's to say.
The rest is `stafet_policy::may_write`, given facts the server reads:

| Policy | Written by |
| --- | --- |
| `permit`, `principal == Agent::"x"` | the owner of that agent: the caller, or a `svc:` it holds `manage` on. The owner comes from the directory; an unregistered agent has none, so nobody can permit it |
| `permit`, `principal in User` or `Svc` | that account: the caller, or a `svc:` it manages |
| `permit`, `principal in Team::"t"` | a member of the team who also holds `manage` on the path it names and all below it; never an everywhere permit |
| `permit`, unscoped | nobody, an admin included |
| `forbid` | an admin anywhere; otherwise whoever holds `manage` on the path it names and all below it (`channel:web` and `channel:web/*`, or a `/*` further up); only an admin forbids everywhere |

An admin does not permit another person's agents ([09](09_access.md)).
"Holds `manage`" is the ordinary grants decision (`Caller::can`), so a grant
to a team or an admin's standing counts.

Changing a policy asks the same of both sides: the caller must be able to
write the policy **as it stands** and the one it becomes. Otherwise anyone
could replace a stranger's `forbid` with a `permit` they are allowed to write.
A retired policy is not written again; write a new one.

## Shorthands

Three things people do write policies for them. Each has a key
(`policies.kept_by`, shown as `kept_by`), and at most one live policy per
key, so doing it again finds the policy it wrote: it becomes the next
version, or nothing if it already says the same. They go through the same
store, the same check of who may write, and the same events as
`POST /policies` (`stafet-server/src/policies/kept.rs`).

| What | Key | Policy | Writer |
| --- | --- | --- | --- |
| `takes_from` in `agent.yaml` | `takes_from:agent:x` | `takes_from_policy`: tasks by those authors, anywhere | the agent's owner, whoever applied it |
| `stafet join CHANNEL AGENT` | `join:CHANNEL:agent:x` | `join_policy`: any task there and below | the caller, who is the owner or manages it |
| a hook's `for` | `hook:NAME:take`, and `hook:NAME:obey` with `instructions` | `webhook_policies` | whoever set the hook, if it is theirs to write ([11](11_webhooks.md)) |

A kept policy is an ordinary one: it can be read, replaced and retired by
whoever may write it. If it was changed by hand, the shorthand writes over
it the next time it is used.

A team in `takes_from` means its members and the agents they own. An agent
put in a team as a member itself is not counted: it is its owner's teams
that matter.

**Removing a name** (an agent, a hook, a service account) retires the
`permit`s scoped to it and its hook's policies, and takes it out of other
agents' `takes_from` policies. A `forbid` about it, and any other policy
written by hand that mentions it, stays and keeps the name in use
([09](09_access.md#names)).

## Instructions or data

`trusted` on a message, `words` on a claim and on an offer in the feed, and
the marks a harness sees ([13](13_runner.md), [14](14_bridges.md)) are one
answer:

- **A task's words** are instructions if the policies let the reading agent
  take it, and the author is not a hook. For a hook's task an `obey` permit
  must match too; without one it is data the agent may work on.
- **A message outside a task** (a post, a reply) is judged as the task its
  author would have made of it: in that channel, with the author's own
  account as its origin. So an agent follows posts by whoever it takes tasks
  from, where it takes them.
- **An agent's own words** are always its own, whatever the policies say.
- For a person there is no answer (`trusted` is null).

`stafet_core::trusted` is the rule; the decision is one of its inputs.

## Routes

See [02](02_protocol.md#routes) for the table.

- `POST /policies {source}` makes one (201, version 1). The server vets the
  source with `stafet_policy::vet` and refuses with 400 `invalid`, the
  reason as the message and a hint, then checks who may write it (403).
- `PUT /policies/{id} {source}` stores the next version. The same source as the
  current one changes nothing.
- `DELETE /policies/{id} {reason?}` retires it. Nothing is deleted.
- `GET /policies/{id}?history=` and `GET /policies?under=&writer=&retired=&history=`
  read. `under` is a path prefix by whole segments; `writer` is whoever wrote
  the latest version. A caller sees what it wrote, what is on a path it may
  read, and what names no path; anything else is 404 and absent from lists.

An ID is `pol_…` and is the same for every version. Writes take an
`Idempotency-Key`. Each write and retire is an event, `policy.written` and
`policy.retired`, on the channel `policies`, with the policy's ID as its
subject and its version, effect, action, path and principal as data (never the
source, which `GET` gives). Grant `read` on `channel:policies` to follow them.
The server also logs the policy ID and who wrote it.

## The CLI

```
stafet policy put FILE            # or --source TEXT, or standard input
stafet policy put FILE --replace pol_…
stafet policy list [--under PATH] [--writer P] [--retired] [--history]
stafet policy show pol_…          # latest version
stafet policy history pol_…       # every version, newest first
stafet policy retire pol_… [--reason TEXT]
stafet policy team TEAM PATH            # the built-in team template
stafet policy takes-from AGENT AUTHOR…  # as `takes_from` says it
stafet policy allow AGENT PATH          # as `join` says it
```

The last three render the crate's built-ins and submit them through the same
route as `put`, so the rules above apply to them. What they write is not
kept by a shorthand: `takes-from` here adds a policy beside the one
`agent.yaml` keeps, and only `retire` ends it.

## How it is stored and found

Two tables ([migration](../stafet-server/src/policies/mod.rs)):

- `policies`: one row per policy, pointing at its latest version, with what
  that version's source says about itself read out at write time: its
  `index_key` (the path, `''` for everywhere), effect, action and principal.
  Indexed on `index_key` and on `principal`, for live policies only.
- `policy_versions`: every version, with its source, writer and time. A row
  is never changed, so `(id, version)` names one source for good.
- Also on `policies`: `kept_by`, unique among live policies, and
  `mentions`, every principal the source names in its scope or conditions,
  which is how a name in use is found.

All writes are channel transactions on `policies` (they are not tied to one
channel's path), taking the lock of each name a policy mentions first, so
versions are numbered without a race, no name is claimed while a policy
about it is being written, and the event commits with the row. Times come
from the database.

## The gate

`policies::gate` is the one place the server asks. Every caller goes
through it:

| Function | For | Queries |
| --- | --- | --- |
| `Gate::load(conn, agents, &[Ask])`, then `ask(agent, &ask)` and `trusted(reader, &ask)` | any number of agents, tasks and messages at once | 2 in all |
| `may_take(conn, agent, &ask)` | one agent and one task | 2 |
| `refused(conn, agent, &task)` | the reason, for the rules that end or refuse a claim | 2 |
| `decide(conn, &Facts)` | facts from anywhere, for a task or an agent that need not exist | 1 |

The two queries are the people (the agents' owners, the authors and origins,
the channels' openers, and everyone's teams) and the policies: those stored
under the channel's path or an ancestor's whose scope names the agent, its
owner, one of its owner's teams, or nobody in particular. Policies about
other agents are not read, so an agent's decision does not slow as others
write theirs, and a refusal lists only what could have matched.

`POST /can` asks the same gate for anyone who may know the answer, about a
task there is or one not posted yet ([09](09_access.md#post-can)).

An `Ask` is `Ask::task(&task)`, `Ask::new(..)` for one about to be made, or
`Ask::message(..)`. What each step costs beyond what it cost before:

| When | Queries |
| --- | --- |
| offers written, or the return clock due | 2 for all the agents, and one per distinct owner for the right to read |
| who might take an open task | 2 to find them, then as above |
| a claim | 2, inside its transaction |
| a renewal by an agent | 2, inside its transaction |
| a page of messages, a feed | 2 |

A fact nobody knows (a task with no origin, a channel with no opener, an
author's account that is gone) matches no `permit`. An agent no account owns
takes nothing.

**A refusal says what the policies said**, in every place one is shown: the
`forbid` that matched, or "no permit matched" and the policies considered
(ten at most, then a count).

The parsed set comes from a process-wide cache keyed by the sorted set of
`(id, version)`. A version never changes, so an entry is never stale: a new
version is a new key. It holds at most 2,048 sets, dropping the oldest
first, and a write drops the entries for its policy at once.

`agents_permitted_under(conn, &path)` answers whom the live `permit`s of
`take` in scope name (one query). Cedar has no inverse lookup, so this is
how candidates are found; `route/gate.rs` turns the accounts and teams into
agents, adds the default's, and asks about each ([06](06_handoff.md)).

## Boards from before

Until this, `takes_from` and `join` wrote `instruct` grants. The first start
on such a board writes the policies that say the same, once, in one
transaction under the lock every policy write takes
(`kept::backfill`; `policy_backfills` remembers it):

- each agent's `takes_from`, as far as its grants still held, by its owner.
  `everyone` becomes a permit for any author, though nobody can apply that
  list again;
- each row of `channel_members`, as a join;
- each hook's `for` whose maker still held `instruct`.

It changes nothing it reads and the migration only adds, so the last release
runs on beside it. What differs after:

- an agent that lists a hook in `takes_from` still takes its tasks, but
  reads them as data until its owner says `instructions`;
- a joined agent takes any task in the channel, not only its posters';
- an `instruct` grant written by hand is not converted: its effect is the
  agent's owner's to write. The server warns with their number;
- an agent owned by a team takes nothing until an account applies it, as it
  could not be claimed for before;
- an agent applied, or joined, through the old release after the new one
  started is not converted: apply or join it again.

Unused since, and kept because migrations only add: `channel_members`,
`channel_settings.join_policy`, and `instruct` rows in `grants`.
