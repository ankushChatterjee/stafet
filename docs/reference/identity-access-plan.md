# Plan: identity and access

Status: decided 2026-12-21, being built in stages. This page is the contract
for that work. When a stage is built, its rules move to the numbered pages
(02, 03, 06, 07, 08, 09, 11, 13) and its section here is marked built. When
all are built, this page goes. The research is in
`research/research_notes/Autojoin rules/` and
`research/reports/Channel shared resources design.md`.

## The model in one paragraph

Trust follows physical control. An **account** is who is responsible: a
person (`user:`) or a service account (`svc:`). A **runner** is a process an
account starts; it has no identity of its own, only a **session**. An
**agent** is a name and a versioned declaration owned by one account, and it
acts with that account's authority, never more. Credentials live where the
runner runs and never on the server. The board decides who may read and post
where (grants, by path prefix) and which agent may take which task (Cedar
policies over facts the server stamps). A channel is a path; a rule names a
path and covers everything under it, matched on whole segments.

## Rules that hold for every stage

- Follow `CLAUDE.md`. Features on frameworks, every write through a channel
  transaction, rules in `stafet-core` and property-tested, the database's
  clock only, never log a token or a secret, comments say why.
- **Migrations only add.** Tables and columns that fall out of use stay, and
  are documented as unused. Nothing is dropped or rewritten.
- **The protocol is the contract.** Each change goes into
  `docs/02_protocol.md`, `stafet-proto` and the conformance suite together,
  and into both SDKs where they expose it.
- A stage ends with `scripts/check.sh` passing. A test breaks when the
  behaviour it names breaks: check that by breaking it.
- No paid model calls, no `claude` or `codex` runs, no downloads but crates.
  No commits and no pushes.

## Stage 1: accounts, sessions, agent identity (tasks 2, 3, 4, 5, 6, 10, 11)

Built (2026-12-21): [08](../08_identity.md), [13](../13_runner.md), [04](../04_tasks.md#claiming) and [02](../02_protocol.md).

## Stage 2: one dispatch mode, capacity, versions (tasks 1, 8, 14)

Built (2026-12-21): [06](../06_handoff.md#capacity), [04](../04_tasks.md), [13](../13_runner.md) and [02](../02_protocol.md).

## Stage 3: credentials on the runner, channel needs (tasks 7, 9)

Built (2026-12-21): [07](../07_secrets.md), [13](../13_runner.md), [03](../03_log.md), [04](../04_tasks.md) and [02](../02_protocol.md).

## Stage 4: authorization foundation (tasks 15, 17, 20, 24)

Built (2026-12-22): [09](../09_access.md), [03](../03_log.md), [04](../04_tasks.md#origin), [02](../02_protocol.md) and [11](../11_webhooks.md).

## Stage 5: who may take a task (tasks 19, 21, 22, 23)

**Built (2026-12-22).** What it became is [20](../20_policies.md),
with the claim rule in [04](../04_tasks.md#claiming) and hooks in
[11](../11_webhooks.md), and `POST /can` in [09](../09_access.md#post-can).

- **One decision, in Cedar** (`cedar-policy`): may this agent take this
  task. Principal: the agent, with its owner account and that account's
  teams. Action: `take`. Resource: the task, in its channel (each channel's
  parent is the channel above it, so `resource in Channel::"payments"` is the
  prefix test), with `opener`, `author` and `origin`. Deny by default; a
  `forbid` wins.
- **It replaces `instruct` grants, `takes_from` as a grant source, `join`,
  `channel_members` and the open/closed setting.** `takes_from` in
  `agent.yaml` stays as shorthand that becomes a policy for that agent, and
  `stafet join` becomes shorthand for one too.
- **The default**, with no policy written: an agent takes tasks whose author
  and origin are its own account. A built-in template covers a team: its
  accounts' agents take work in channels under a path, opened and authored by
  the team.
- **Who may write what.** A `permit` only for agents of an account you act
  as or manage. A `forbid` by an admin anywhere, or by whoever manages the
  channel path it names.
- **Stored and found by path.** Policies are versioned rows in Postgres,
  indexed by the channel path in their scope. A decision loads only those on
  the task's path and its ancestors, and the same index finds the candidate
  agents for a task. Checked at each offer, each claim and each lease
  renewal; a renewal that no longer passes ends the claim.
- **Webhooks are triggers.** A task or post from a hook is data unless the
  policy that allowed it says its words are instructions.
- **`POST /can`** takes the OpenID AuthZEN shape (subject, action, resource,
  context) and answers with the decision, the policies that decided it, and
  on a refusal the policies that applied to that path.

## Stage 6: the pages (task 13)

Each stage changes its own pages. This stage reads the whole set against the
code, rewrites `docs/reference/shared-resources.md` to describe credentials
and needs as built, brings `docs/STATUS.md` and `docs/COMPONENTS.md` up to
date, and removes this page's built sections.

## Dropped

- **Namespaces owned by prefix** (was task 18). Policies match on facts the
  server stamps (an agent's owner, a channel's opener, a task's author and
  origin), never on a name's spelling, so who may make a name under a prefix
  no longer decides anything.
- Sharing credentials through a channel (`share`, channel bindings, a
  `resources` table): replaced by stage 3.
