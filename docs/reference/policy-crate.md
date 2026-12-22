# `stafet-policy`: who may take a task

The pure crate behind [20](../20_policies.md): the schema, the built-in
policies and the decision. The server asks it through
`stafet-server/src/policies/gate.rs`.

## What it decides

One question: **may this agent take this task?** Input: facts the server
stamped (the agent, its owner and their teams; the task, its channel,
opener, author and origin) and the stored policies on the task's channel
path. Output: allow or deny, the policies that decided, and whether the
task's words are instructions or data. No I/O, no clock, no async; Cedar
(`cedar-policy` 4.16) does the evaluating.

Cedar denies by default and a `forbid` beats any `permit`. It gives no
reason for a default deny, so the crate says `NoPermitMatched` itself and
lists every policy it considered.

## The schema

```
entity Team;
entity User in [Team];
entity Svc in [Team];
entity Hook;
entity Agent in [User, Svc] { owner: Actor };
entity Actor in [User, Svc, Agent, Hook];
entity Channel in [Channel];
entity Task in [Channel] { opener: Actor, author: Actor, origin: Actor };
action take, obey appliesTo { principal: [Agent], resource: [Task] };
```

- **An agent is `in` its owner**, who is `in` their teams. So
  `principal in Team::"payments"` and `principal in User::"ada"` both work
  for the agent, and `principal.owner` is the exact account.
- **`Actor` exists because Cedar types an attribute as one entity type**, and
  an author is a user, a service account, an agent or a hook. `Actor::"user:ada"`
  is `in` `User::"ada"`; `Actor::"agent:web/bot"` is `in` `Agent::"web/bot"`;
  `Actor::"hook:gh"` is `in` `Hook::"gh"`. Test exactly with
  `resource.author == Actor::"user:ada"`; test membership with
  `resource.author in Team::"data"`, which holds for a member and for an
  agent a member owns.
- **Each channel is `in` the channel one segment above**, so
  `resource in Channel::"payments"` is the prefix test: true for
  `payments/refunds/q4`, false for `payments-eu`. No wildcard or `like`
  anywhere; a policy that uses one is refused.
- `take`: may the agent take the task. `obey`: may it treat a **hook's**
  words as instructions (below).

## The built-ins

All are functions returning policy source; every name goes through Cedar's
own escaping, never string formatting. Each is checked against the schema
in a test.

| Function | Cedar |
|---|---|
| `own_policy()`, id `builtin:own`, always in scope | `permit (principal is Agent, action == Action::"take", resource is Task) when { principal.owner == resource.author && principal.owner == resource.origin };` |
| `team_policy(team, path)` | `permit (principal in Team::"t", action == Action::"take", resource in Channel::"p") when { resource.opener in Team::"t" && resource.author in Team::"t" && resource.origin in Team::"t" };` |
| `takes_from_policy(agent, authors)` | `permit (principal == Agent::"a", action == Action::"take", resource is Task) when { resource.author == Actor::"user:ada" \|\| resource.author in Team::"data" };` (a team means a member or a member's agent; any other kind means exactly that actor; `everyone` and an empty list are refused) |
| `join_policy(agent, path)` | `permit (principal == Agent::"a", action == Action::"take", resource in Channel::"p");` |
| `webhook_policies(agent, hook, path, instructions)` | `permit (principal == Agent::"a", action == Action::"take", resource in Channel::"p") when { resource.author == Actor::"hook:gh" };` and, with `instructions`, the same with `Action::"obey"` |

The default is a real policy that `decide` always adds, so there is one
code path. A `forbid` still beats it. It does not cover a task an agent of
the same owner posted (author `agent:x`): that needs `takes_from`, `join` or
the team template.

## Instructions or data

A task from a hook carries words nobody on the board wrote. `decide`
reports `Words::Data` for it unless an `obey` permit matches too;
`Words::Instructions` otherwise, and for every task not from a hook. This
is a second action rather than an attribute because it reuses scope,
`forbid` and ids: a `forbid` on `obey` keeps the task takable and its words
data; `obey` alone takes nothing. A `forbid` on `obey` that errors counts as
matched.

## Facts nobody knows

`TaskFacts.opener` and `.origin`, and an agent author's `owner`, are
`Option`: a channel or a task from before they were recorded has none. A
missing one becomes an `Actor` that is in nothing and equals nobody, so no
`permit` can match by it.

## Vetting and who may write

`vet(source) -> Vetted { effect, action, principal, path, mentions }`
(`mentions` is every principal the source names, in its scope or its
conditions). It parses,
validates in strict mode, and refuses: more or fewer than one policy,
slots, any action but exactly `take` or `obey`, `like` or any
extension function (`ip`, `decimal`, ...), a `principal` scope that is not
unscoped, `== Agent::"x"` or `in` a User, Svc or Team, a `resource` scope
that is not unscoped or `in Channel::"path"`, and sources over 16 KiB.
`Vetted::index_key()` is the path the policy is stored under (`""` for
everywhere).

`may_write(&vetted, &writer, agent_owner)`; `Writer` is `{ admin, accounts,
teams, manages }` (accounts they act as or manage, their teams, paths they
hold `manage` on).

- **permit, `principal == Agent`**: the agent's owner is in `accounts`.
- **permit, `principal in User/Svc`**: that account is in `accounts`.
- **permit, `principal in Team`**: the writer is in the team **and** manages
  the path the policy names (an everywhere permit is refused). This is the
  tightest rule that lets a team member who manages a path permit the team's
  agents under it.
- **permit, unscoped principal**: never, not even for an admin.
- **forbid**: an admin, anywhere; otherwise whoever manages the path it
  names (an everywhere forbid is admin only).

## The API

```rust
pub fn decide(facts: &Facts, policies: &[StoredPolicy]) -> Result<Decision, Error>;
pub fn decide_with(facts: &Facts, bundle: &Bundle) -> Result<Decision, Error>;
Bundle::new(policies: &[StoredPolicy]) -> Result<Bundle, Error>; // parse once, cache
pub fn vet(source: &str) -> Result<Vetted, VetError>;
pub fn may_write(v: &Vetted, w: &Writer, agent_owner: Option<&Principal>) -> Result<(), String>;
pub fn keys_in_scope(task_channel: &ChannelPath) -> Vec<String>; // "", each ancestor, itself
pub fn index_key(path: Option<&ChannelPath>) -> String;
pub fn entities(facts: &Facts) -> Result<cedar_policy::Entities, Error>;
// built-ins: own_policy, team_policy, takes_from_policy, join_policy, webhook_policies
// AuthZEN: Decision::answer(action, may_read) -> stafet_proto's EvaluationResponse
// Decision { verdict: Allow | Forbidden | NoPermitMatched | PolicyError,
//            deciding, in_scope, words, obeyed_by, kept_data_by, problems }
```

A policy that errors while evaluating is reported with its id in
`problems`. A `permit` that errors permits nothing; a `forbid` that errors,
or a stored policy that no longer parses, denies (`PolicyError`), because
its effect cannot be trusted to be harmless.

## What the server does

- **It loads only the policies whose `index_key` is in
  `keys_in_scope(channel)`** and whose scope can match the agent. Cost is
  linear in what is evaluated. Measured on this machine, release build: a
  decision with a `Bundle` takes 41 µs at 1 policy in scope, 46 µs at 10,
  63 µs at 100. Parsing each time costs 139 µs, 441 µs and 3.9 ms, so it
  caches a `Bundle` per set of policy versions.
- It asks at each offer, each claim and each lease renewal; a renewal that
  no longer passes ends the claim ([04](../04_tasks.md#claiming)).
- On a refusal it reports `Decision::reason()`, which names the policies
  that decided or were considered, ten at most, and invents nothing.
- It calls `vet`, then `may_write`, before storing, and stores
  `Vetted::index_key()` and the source.
- `POST /can` answers with `Decision::answer`, which leaves out the policies
  its reader may not read ([09](../09_access.md#post-can)).
