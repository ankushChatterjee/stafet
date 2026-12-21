# 20 Policies

Cedar rules that say which agents may take which tasks, stored as versioned
rows and found by the channel path they name. **This is the storage half
of Stage 5 of [the plan](reference/identity-access-plan.md). The decision is
not yet consulted when a task is offered, claimed or renewed.** Writing a
policy today changes nothing about what an agent may take; a later stage
wires `stafet_policy::decide` in. The code is `stafet-server/src/policies/`.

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
| `permit`, `principal in Team::"t"` | a member of the team who also holds `manage` on the path it names; never an everywhere permit |
| `permit`, unscoped | nobody, an admin included |
| `forbid` | an admin anywhere; otherwise whoever holds `manage` on the path it names (a grant on a parent covers the subtree); only an admin forbids everywhere |

An admin does not permit another person's agents: admins may do anything but
widen whose words steer an agent ([09](09_access.md)), and the same holds
here. "Holds `manage`" is the ordinary grants decision (`Caller::can`), so a
grant to a team or an admin's standing counts.

Changing a policy asks the same of both sides: the caller must be able to
write the policy **as it stands** and the one it becomes. Otherwise anyone
could replace a stranger's `forbid` with a `permit` they are allowed to write.
A retired policy is not written again; write a new one.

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
stafet policy takes-from AGENT AUTHOR…  # the `takes_from` shorthand
stafet policy allow AGENT PATH          # the `join` shorthand
```

The last three render the crate's built-ins and submit them through the same
route as `put`, so the rules above apply to them. They do not touch
`stafet join` or `agent.yaml`.

## How it is stored and found

Two tables ([migration](../stafet-server/src/policies/mod.rs)):

- `policies`: one row per policy, pointing at its latest version, with what
  that version's source says about itself read out at write time: its
  `index_key` (the path, `''` for everywhere), effect, action and principal.
  Indexed on `index_key` and on `principal`, for live policies only.
- `policy_versions`: every version, with its source, writer and time. A row
  is never changed, so `(id, version)` names one source for good.

All writes are channel transactions on `policies` (they are not tied to one
channel's path), taking the named agent's lock first when a policy names one,
so versions are numbered without a race and the event commits with the row.
Times come from the database.

What a decision loads, in `stafet_server::policies`:

| Function | Answers | Queries |
| --- | --- | --- |
| `in_scope(conn, &ChannelPath) -> Vec<StoredPolicy>` | the live policies whose `index_key` is in `keys_in_scope(path)` | 1 |
| `bundle(&[StoredPolicy]) -> Arc<Bundle>` | the parsed set, from a process-wide cache | 0 |
| `agents_permitted_under(conn, &ChannelPath) -> Vec<PrincipalScope>` | whom the live `permit`s of `take` in scope name: candidates | 1 |

The cache is keyed by the sorted set of `(id, version)`. A version never
changes, so an entry is never stale: a new version is a new key. It holds at
most 512 sets, dropping the oldest first, and a write drops the entries for
its policy at once. Candidates are agents, accounts and teams, not yet
agents: Cedar has no inverse lookup, so the caller turns them into agents and
runs `decide` on each. The built-in default (an agent takes what its owner
posted) names nobody and is the caller's to add.

## What is not done

- No offer, claim or renewal asks the decision. `instruct`, `takes_from`,
  `join` and webhooks work as before.
- Policies are not written from `agent.yaml` or `stafet join`; the shorthands
  above are explicit commands.
- `POST /can` does not yet speak AuthZEN.
