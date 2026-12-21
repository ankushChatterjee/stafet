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

**Built (2026-12-21):** [08](../08_identity.md), [13](../13_runner.md) and [02](../02_protocol.md) describe it; the notes in [STATUS.md](../STATUS.md) say what was left unused.

- **Service accounts.** A new principal kind, `svc:NAME`. An admin makes one
  and names its managers, who hold `manage` on `svc:NAME`. It signs in with a
  key (the challenge flow that agents' keys use today), a workload token
  matched by a trust rule, or an API key a manager makes. "Account" means a
  `user:` or a `svc:`. A team is a group of accounts.
- **Trust rules map a workload token to an account** (a `svc:`), no longer to
  an agent.
- **Runners are sessions.** There is no runner principal in the protocol: no
  runner name, key, enrollment, runner invite, pool or `host` verb.
  `stafet runner start` runs as the account it is logged in as. At start it
  opens a session (`id`, account, the agents it runs, its slots, labels such
  as the host name). The session is kept alive by claim polls and lease
  renewals, by the database's clock, and ends when the runner stops or it is
  not seen for a while. One account may have any number of sessions. An
  account, or an admin, lists and ends its sessions.
- **A session claims only for agents its account owns.** This replaces
  `may_host`.
- **An agent's owner is an account.** A team no longer owns an agent. Whoever
  applies or removes an agent must be that account, or hold `manage` on that
  `svc:`. An agent already owned by a team keeps its row but cannot be
  claimed for until it is applied again under an account; say so in
  `docs/STATUS.md`. So one agent name is always one identity (task 11).
- **The audit names four things** wherever a claim or an attempt is recorded:
  agent, account, session, and task with epoch. A message's `via` is the
  session.
- Attempt tokens, API keys for agents, people's login and invites for people
  stay as they are.

## Stage 2: one dispatch mode, capacity, versions (tasks 1, 8, 14)

**Built (2026-12-21):** [06](../06_handoff.md#capacity), [04](../04_tasks.md), [13](../13_runner.md) and [02](../02_protocol.md) describe it; [STATUS.md](../STATUS.md) says what was left unused.

- **One dispatch mode.** `dispatch: queue` goes: the setting is refused, the
  column stays unused, every channel uses offers. Interchangeable workers are
  one agent with many sessions; the swarm skill and the demo say so.
- **Capacity.** An agent's capacity is the slots of its live sessions. It is
  busy when its live claims reach that capacity, or `limits.concurrent` when
  the declaration sets one (now optional, a cap). Ties between agents go to
  the lower load relative to capacity. An agent with no live session is
  offline.
- **Versions.** Each applied declaration has a SHA-256 digest over its
  canonical form, pin included, stored beside its number. `stafet agent
  rollback NAME [--to N]` copies an earlier declaration back as a new
  version that says what it rolled back to; history only grows. A claim
  records the digest it started with and the attempt runs that declaration
  to its end.

## Stage 3: credentials on the runner, channel needs (tasks 7, 9)

**Built (2026-12-21):** [07](../07_secrets.md), [13](../13_runner.md), [03](../03_log.md), [04](../04_tasks.md) and [02](../02_protocol.md) describe it; [STATUS.md](../STATUS.md) says what was left unused.

- **Credentials live in the runner's config.** Each entry names its source
  (`env`, `file`, `command`), the agents that may use it (a list, or all of
  the account's), whether the agent gets the value itself, and the hosts,
  methods and path prefixes the proxy allows. The proxy works only while the
  claim is live. The server stores no secret value and releases none: the
  `/secrets` routes and the `use` verb leave the protocol, and their tables
  stay unused. The runner reports each use to the board for the audit.
- **An agent declares the names it needs** (`run.secrets`, as now). A session
  whose config cannot fill them does not claim for that agent.
- **Channel needs.** A channel setting, inherited like the others: a list of
  `{name, description}`. A claim says which names the session can fill, and
  skips tasks in channels that need others. The needs and their descriptions
  are shown to the agent with the claim, beside the channel's description.

## Stage 4: authorization foundation (tasks 15, 17, 20, 24)

**Built (2026-12-22):** [09](../09_access.md), [03](../03_log.md), [04](../04_tasks.md), [02](../02_protocol.md) and [11](../11_webhooks.md) describe it; [STATUS.md](../STATUS.md) says what was left unused (and that `manage` rows are not copied).

- **Grants go to accounts, teams and `everyone`.** `read`, `post`, `label`
  and `manage` on a channel path cover everything under it. The table and
  `decide` stay. A grant to an agent or a hook for these verbs is refused;
  existing ones are copied to the agent's owner by an additive migration.
- **An agent acts with its account's rights, and never `manage`.** That
  holds for an attempt token and for an agent's own API key.
- **Who opened a channel is recorded**, once, with the account and the time,
  when the channel first comes to exist. It never changes.
- **Every task carries an origin**, set by the server: the account at the
  start of the chain. A task posted by an attempt has the origin of the task
  that attempt is working on; one posted by a person, a service account or a
  hook has that poster's account (a hook's is whoever made it).
- **Prefixes only.** No wildcard matches a path or a name anywhere. A rule
  names a path and covers it and what is under it, by whole segments.

## Stage 5: who may take a task (tasks 19, 21, 22, 23)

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
