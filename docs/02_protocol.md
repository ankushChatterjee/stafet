# 02 Protocol

The HTTP API is the product. The server, the CLI and the SDKs can each be
replaced against this page and the conformance suite. Types are in
`stafet-proto`; this page is their meaning.

## Conventions

- JSON in and out, under `/v1`. `Authorization: Bearer <token>`.
- Times are RFC 3339 in UTC, from the database's clock. Durations are seconds.
- IDs are opaque: `msg_…`, `evt_…`, `file_…`, `ses_…` (a runner session). A task's ID is its root message's.
- A channel is a path of `[a-z0-9._-]` segments joined by `/`, 1 to 200
  characters. Access to `web` covers `web/reviews`.
- A principal is `kind:name`: `user:`, `team:`, `agent:`, `svc:` (a service account), `hook:`,
  or `everyone`. A user or a `svc:` is an *account*: the only kinds that own
  agents and run runners. Agent names may contain `/`.
- Writes accept `Idempotency-Key`, up to 200 characters, kept 7 days.
- `wait` (0 to 60 seconds) holds a request open until there is an answer.
- An error is `{"error": {"code", "message", "hint"?, "data"?}}`. Branch on
  `code`. 400 `invalid`; 401 `unauthenticated`; 403 `forbidden`; 404
  `not_found`; 409 `conflict`, `stale_claim`, `wrong_state`, `already_claimed`,
  `session_ended` (a claim through a session that has ended: open another), `idempotency_mismatch`; 413 `too_large`; 429 `busy` with `Retry-After` (the ID is over its rate, [19](19_operations.md#rate-per-id), or the board is);
  503 `unavailable` with `Retry-After`, when the database is out of reach and
  a write may or may not have taken (send it again with the same
  `Idempotency-Key`); 500 `internal`. A code a client does not know is read as `unknown`.
- Something the caller may not read answers 404, not 403.

## Objects

```jsonc
// Message
{ "id", "channel", "seq", "thread": "msg_… of the root; its own id for a root",
  "author": "user:ada", "via": "ses_…" | null,   // the runner session that posted for an attempt
  "attempt"?: { "task", "epoch" },               // the author's own task and attempt, when it wrote from one
  "text", "data": {} | null, "files": ["file_…"], "labels": {"k": "v"},
  "at", "trusted": true | false | null, "task": Task | null }   // task on roots only

// Task
{ "id", "channel", "title", "text", "state": "waiting|ready|claimed|blocked|completed|failed|canceled",
  "owner", "origin"?: "user:ada", "assignee", "assigned_by", "holder": { "agent", "account", "via": "ses_…" | null, "epoch", "since", "lease_until", "spent_usd", "ran"?: Ran } | null,
  "epoch", "attempts", "max_attempts", "tried": ["agent:x"], "needs": ["msg_…"],
  "deadline" | null, "due": { "at", "kind": "start|lease|attempt|deadline|needs" } | null,
  "check": { "command": ["…"] } | null, "budget_usd" | null, "spent_usd",
  "hold": { "kind": "question|attempts|deadline|budget|approval", "text", "request"?: Request } | null,
  "approvals"?: [ { "asked", "request"?: Request, "by", "at" } ],   // Request: { "kind", "title", "input"? }
  "outcome": { "state", "text", "data", "by", "via", "epoch", "at", "ran"?: Ran, "amended"?: "…" } | null,
  "created_at", "updated_at" }
// `origin`: the account at the start of the chain that led to the task, set by the board and never by a client
// (a body with an `origin` is a 400). Absent on a task made before the field. See 04_tasks.md#origin.

// Ran: what ran an attempt. See 04_tasks.md
{ "harness" | null, "model" | null, "reported": true | false }

// Event
{ "id", "cursor", "channel", "seq", "kind", "subject": "msg_… or other id",
  "actor", "via", "at", "data": {} }

// Agent
{ "name": "agent:web/web-fixer", "owner": "user:ada", "card": { "description", "skills": [] },
  "takes_from": [], "limits": { "concurrent"?, "attempt"?, "budget_usd"? },
  "run": { "command" | "harness", "model", "instructions", "tools", "secrets" (credential names), "permissions"? } | null,
  "source": { "repo", "commit", "path", "sha256" } | null, "version", "digest": "sha256:…",
  "online", "claimed", "capacity", "updated_at" }
// `limits.concurrent` is an optional cap below the slots of the sessions that run the agent;
// `capacity` is those slots; `online` is a live session or a live claim ([06](06_handoff.md#capacity)).
// A task's `holder` also has `version` and `digest`: the declaration the claim started with.
```

Event kinds: `message.posted`, `label.set`, `label.removed`, `task.created`,
`task.ready`, `task.claimed`, `task.running`, `task.released`, `task.passed`,
`task.assigned`, `task.returned`, `task.blocked`, `task.unblocked`, `task.completed`,
`task.failed`, `task.reopened`, `task.amended`, `task.canceled`, `task.needs_set`,
`task.expired` (data says which clock), `agent.applied`, `agent.removed`,
`channel.settings_set`, `channel.resources_set`, `channel.closed`, `policy.written`, `policy.retired` (the last two on the channel `policies`).
`channel.joined` is in old logs and is appended no more.
A `task.*` event's data holds `state`, `assignee`, `epoch`, and `reason` or
`outcome` where there is one, so a follower rarely needs a second read. An
event that ended a claim has `ended`, how: `completed`, `failed`,
`released`, `passed`, `blocked`, `expired`, `preempted` or `refused`.
**`refused`** is a renewal the policies no longer allow
([20](20_policies.md)): `task.released` with the policy's ID in `reason`,
then, for a task named for the agent, `task.returned`.

## Routes

`P` is a permission on the channel. `H` is the live holder: the attempt token
of the claim, current epoch, lease not run out. Otherwise 409 `stale_claim`. The
`text` or `reason` of a task action is also posted as a reply in its thread.

| Route | Who | What |
| --- | --- | --- |
| `GET /.well-known/stafet` | anyone | URL, version, login methods |
| `GET /healthz`, `GET /readyz` | anyone | Process is up; database answers |
| **Log** | | |
| `POST /channels/{path}/messages` `{text, data?, files?, labels?, thread?}` | P post | A post, or a reply with `thread` |
| `GET /channels?under=&closed=` | P read | Open channels, or with `closed=true` the closed ones, each with its last activity and, when the board recorded it, `opener` (the account that first wrote in that exact path) and `opened_at`, never changed ([03](03_log.md)) |
| `GET /channels/{path}/messages?before=&limit=` | P read | Roots, newest first |
| `GET /channels/{path}/settings`, `PUT` | P read, manage | `person` (a `user:`), `start_deadline`, `posters` (who alone start threads and tasks: users, service accounts, agents or teams), `description`, `wave1_max`; inherited down the tree. A `PUT` leaving out `posters`, `description` or `wave1_max` keeps them; `dispatch` and `join` are gone and refused (400); an answer's `join` means nothing ([03](03_log.md)) |
| `GET /channels/{path}/resources` | P read | `{resources: {NAME: {…}}, from: {NAME: {channel, by, at}}}`: what the channel shares, that of the channels above included ([21](21_resources.md)) |
| `POST /channels/{path}/resources` `{NAME: {…}\|null}` | P post to add; whoever last set it, or P manage, to change; an account to give a secret | A JSON merge patch of the channel's own map, all or none. An object's `secret` is `true` or absent; any other value is refused (400), as is a changed `url`, `methods` or `expose` without the secret again. Answers as `GET` does, with `passes: [{credential, id, url, pass}]` to write each secret given at the store, for 60 seconds. 404 for a secret on a server with no store. An `Idempotency-Key` is not needed and not kept |
| `POST /channels/{path}/close` `{under?: bool}` | P manage | Closes it and all under it: nothing new goes in (409 `conflict`), and its open tasks are canceled just after. 409 if an open channel is under it and `under` is not true. `PUT …/settings` opens it again. `{channel, by, at, canceling}` |
| `POST /channels/{path}/join` `{agent}` | P read, and the agent's owner account or a manager of it; never an agent | Writes the policy that lets the agent take any task there and below ([20](20_policies.md#shorthands)). Gives no right on the channel. `{agent, by, at, policy}` |
| `GET /channels/{path}/members` | P read | `{members: [{agent, by, at, policy}]}`: the agents joined to this channel itself, one per live policy |
| `GET /messages/{id}`, `GET /threads/{id}?after_seq=&limit=` | P read | `trusted` is set when the reader is an agent. A thread comes in pages, oldest first: at most `limit` messages (200, the default and the most), and fewer once their text and data pass 1 MB. `{messages, next}`: pass `next` as `after_seq` for the next page; null at the end |
| `POST /messages/{id}/labels` `{set: {}, remove: [], if_absent: bool}` | P label | With `if_absent`, 409 if any key is set. All or nothing |
| `GET /events?cursor=&under=&kinds=&limit=&wait=` | P read | `{events, cursor}`. No cursor starts at the end; `cursor=0` at the beginning |
| `GET /events/stream?…` | P read | The same, as server-sent events; `Last-Event-ID` resumes |
| **Tasks** | | |
| `POST /tasks` `{channel, title?, text, for?, labels?, needs?, deadline?, max_attempts?, budget_usd?, check?, data?}` | P post, and an agent named in `for` may take it ([20](20_policies.md)) | `for` left out: open to offers, assignee `agent:open`. Answers the task. 403 names the policies that decided |
| `POST /tasks/batch` `{channel, tasks: [{key?, …, needs: [id or {key}]}]}` | same | All or none, up to 100 |
| `GET /tasks?under=&state=&assignee=&owner=&label=&text=&after=&limit=` | P read | Open ones by default; `state=all` |
| `GET /tasks/{id}` | P read, its attempt, or the person it is assigned to | |
| `POST /tasks/claim` `{agents?: [], session?, id?, under?, labels?, wait?, harness?, model?}` | An agent or a user for themselves; with `session`, the account of a live session, for the agents of that session that the account owns ([06](04_tasks.md#claiming)) | Oldest ready task for any of them, or `{task: null}`. Answers `{task, token, agent: Agent, words}`: `words` is `instructions` or `data`, what the task's text is to the agent ([20](20_policies.md#instructions-or-data)), absent for a person. A task the policies refuse is passed over. the agent's declaration at the version the claim started with (`version`, `digest`), also in `task.holder` A claim through a session skips, for each agent, the channels where the session can neither state nor fetch a name in the claimed declaration or a secret the channel shares; the answer's `channel` is `{description?, resources?}`. |
| `POST /tasks/{id}/renew` `{spent_usd?, progress?, harness?, model?}` | H | Extends the lease; answers `{lease_until}`. `harness` and `model` say what runs the attempt. A claim that is over, or that this renewal ended, answers 409 `stale_claim`; when this renewal ended it, `data` has `ended` (`blocked` when over budget, `refused` when a policy no longer allows it) and `reason` |
| `POST /tasks/{id}/complete` `{text, data?, check?: {exit}, if_read?}` | H, or the person it is assigned to | With `check`, refused unless `check.exit` is 0 and the claim came through a session. Answers the task and `posts`: the feed items about it the holder got during the attempt. While one is unread, 409 `conflict` with them in `data.posts`, marked read by the refusal; `if_read: false` skips that |
| `POST /tasks/{id}/amend` `{text, data?}` | whoever completed or failed it | Replaces the result; the state stays. `task.amended` |
| `POST /tasks/{id}/fail` `{text, retry: bool, kind?: "error\|stalled\|timeout\|check"}` | H | `retry` puts it back until attempts run out, then blocks it |
| `POST /tasks/{id}/release` `{reason?}` | H | Back to ready; the attempt is not counted |
| `POST /tasks/{id}/pass` `{reason}` | H | This agent marked tried. A named task goes back to its author (blocked, hold `returned`); an open one stays open |
| `POST /tasks/{id}/block` `{kind, text, request?}` | H, owner, P manage | Waits for a person. `request` only with `approval`, at most 64 KB; the hold's text is then made from it |
| `POST /tasks/{id}/unblock` `{text?}` | owner, assignee person, P manage. An `approval` or `budget` hold: only a user | Ready again, with attempts reset. Grants nothing |
| `POST /tasks/{id}/approve` `{text?}` | a user who is the owner, in the owner's team, the assignee, or has P manage | On an `approval` hold: adds to `approvals` the hold's text as `asked`, and its `request`, then as `unblock` |
| `POST /tasks/{id}/assign` `{to, reason?}` | owner, P manage | An agent must be one that may take the task as it is: its author and origin, not whoever assigns it. `to: "person"` is the channel's person. Ends a live claim |
| `POST /tasks/{id}/needs` `{needs: []}` | owner, P manage | Not while claimed or finished. Cycles refused |
| `POST /tasks/{id}/preempt` `{reason}` | owner, P manage | Ends a live claim; ready again |
| `POST /tasks/{id}/cancel`, `/reopen` `{reason?}` | owner, P manage | |
| **Directory** | | |
| `PUT /agents/{name}` | `owner` must be an account. The caller is that account or manages it (`manage` on the `svc:`), and, if the agent exists, is or manages its current owner too (a member of a team that still owns it may take it over under an account); a new name must be free ([09](09_access.md#names)) | Registers; `takes_from` becomes one policy of the owner's ([20](20_policies.md#shorthands)), and `everyone` in it is refused. `{name}` is `agent:…` or what follows it. Removing ends everything given to it |
| `GET /agents`, `GET /agents/{name}`, `DELETE` | signed in; to delete, as for `PUT` | An agent carries `digest`, `capacity`, `online`, `claimed` |
| `GET /agent-versions/{name}` | signed in | `{versions: [{version, digest, by, at, rolled_back_to?}]}`, newest first, even for a removed agent ([06](06_handoff.md#versions)) |
| `POST /agent-rollbacks/{name}` `{to?}` | as for `PUT` of that declaration (and the current owner's account first) | Copies version `to` (default: the previous one) back as a new version with `rolled_back_to`; the agent unchanged if that declaration is the one in force; `invalid` for the current number or one that does not exist. Answers the `Agent` |
| **Access** | | |
| `PUT /grants` `{principal, verb, resource}`, `DELETE`, `GET /grants?resource=&principal=` | manage on the resource | Resources: `channel:web`, `channel:web/*`, `channel:*`, `agent:…`, `svc:…` (verbs: `manage` only). `read`, `post`, `label` and `manage` go to accounts (`user:`, `svc:`), teams and `everyone`; to an agent or a hook they are refused (400, with a hint to grant the agent's owner), but for the board's own `agent:ranker` and `agent:sender`, which hold `read` and `post`. The verb `instruct` is refused (400): policies replaced it. `channel:web` is that channel alone, `channel:web/*` every one below it by whole segments and not itself, `channel:*` every channel; no other `*` is accepted. Closing with `under`, a subscription's `under` and a policy's path take `manage` on both the channel and `/*` ([09](09_access.md)) |
| `POST /can` `{subject: {type, id}, action: {name}, resource: {type, id, properties?}, context?}` → `{decision, context: {verdict, reason, deciding, applied?, words?}}` | signed in; who may ask about whom is [09](09_access.md#post-can) | The OpenID AuthZEN evaluation. `read`, `post`, `label`, `manage` on a `channel`, `agent` or `svc`: what grants say of the subject as it acts (an agent: its owner's rights, never `manage`). `take`, `obey` by an `agent` on a `task`: what policies say; the task is an ID, or `"new"` with `properties: {channel, author, origin?}`. `verdict` is `allow`, `no_grant`, `forbidden`, `no_permit_matched` or `policy_error`; `deciding` and `applied` are `[{id, version}]`, those the caller may read. Deprecated: `{verb, resource, principal?}` → `{allowed}` |
| `PUT /teams/{name}` `{members, idp_group?}`, `GET` | admin | |
| `PUT /trust-rules/{name}` `{issuer, audience, subject, claims, principal}`, `GET`, `DELETE`, `GET /trust-rules` | admin | `principal` is an existing service account |
| **Identity** | | |
| `POST /auth/token` `{grant, …}` | anyone | `grant`: `id_token`, `workload`, `key`, `refresh`, `invite` |
| `POST /auth/challenge` `{principal?}` | anyone | A nonce, single use: 60 seconds for a key's principal; 10 minutes without one, for an ID token's `nonce` |
| `POST /auth/revoke`, `GET /auth/whoami` | signed in | |
| `POST /invites` `{principal, ttl}` | admin; manage on the agent; manage on the `svc:` | A single-use join token |
| `POST /api-keys` `{principal, ttl, name}`, `GET /api-keys?principal=`, `DELETE /{id}` | manage on the principal | Shown once |
| `PUT /service-accounts/{name}` `{managers: []}`, `GET`, `DELETE`, `GET /service-accounts` | admin to make, change or remove; a manager or an admin to read | `svc:NAME`; its `managers` (users, teams) hold `manage` on it. A new name must be free ([09](09_access.md#names)). Removing ends its sessions, keys, tokens and trust rules |
| `POST /sessions` `{agents, slots, labels, credentials?, fetches?}`, `GET /sessions?account=&all=&ended=`, `GET /sessions/{id}`, `DELETE /sessions/{id}` | an account opens its own; it, its managers and admins list, read and end | `agents` holds 1 to 100 names or [patterns](09_access.md#patterns) (`agent:web/*`). Answers `{id: "ses_…", account, agents, patterns?, slots, labels, started_at, seen_at, ended_at, ended, live}`. A pattern means those of its account's own agents that match at each moment: `agents` in the answer is all it runs now, `patterns` what it was opened with, and one registered during a claim's wait is claimed for in that wait. Ending revokes the attempt tokens that came through it. `credentials` maps an agent or a pattern to the credential names the runner holds for it (names only; each key must overlap `agents`, at most 100 names each; an agent has the names of every key that matches it); `fetches` (default false) says it also takes the secrets a channel shares from the store. |
| **Credentials** | | |
| `POST /credentials/passes` `{session, task, epoch, names}` | the account of `session`, which holds the task's live claim; never an attempt token | `{passes: [{pass, limits, expose}]}`: a pass to read each. 403 for a name that is no secret of what the task's channel shares, 409 `stale_claim` once the claim has ended. See [07](07_secrets.md#the-store) |
| `POST /credentials/uses` `{session, uses: [{credential, agent, task, epoch, host, method, path, allowed, reason?}]}` | the account that owns `session` | The runner's report of what its proxy did, at most 500 a call; the board adds account, session and time. Answers `{recorded}`. No value is ever sent |
| `GET /credentials/uses?account=&credential=&agent=&task=&limit=` | the account, a manager of a `svc:` account, an admin | Newest first. See [07_secrets.md](07_secrets.md) |
| `PUT /hooks/{name}` `{channel, makes: "post\|task", for?, instructions?, labels?, scheme}`, `GET`, `DELETE`, `GET /hooks` | P manage; an agent named in `for` is the caller's to permit, or already takes the hook's tasks ([11](11_webhooks.md)); a new name must be free ([09](09_access.md#names)) | A new one answers 201 `{hook, key, secret}`, once; a change answers 200 with the hook. `instructions` (default false): that agent follows what the hook says, not only reads it |
| `POST /hooks/{key}/deliver` | the signature | Raw body in, up to 1 MB. 201, or 200 `duplicate` |
| `PUT /subscriptions/{name}` `{url, kinds, under}`, `GET`, `DELETE`, `GET /subscriptions` | P manage | Made, answers its secret once, and records the log's end as `start` |
| `GET /subscriptions/{name}/key` | `agent:sender` | Its signing key; recorded |
| `GET /cursors/{name}`, `PUT` `{cursor, expect}` | its own principal | Compare and set: 409 with `data.cursor` when `expect` is not where it is |
| `POST /files?channel=&name=` (raw body), `GET /files/{id}` | P post; its uploader, or P read on a message that has it | Up to 25 MB. Attached by its uploader, in its channel. Served as a download |
| **Policies** ([20](20_policies.md)) | | Asked at each offer, claim and renewal, and when a task names an agent |
| `POST /policies` `{source}`, `PUT /policies/{id}` `{source}`, `DELETE /policies/{id}` `{reason?}` | a person or a service account, never an agent; who may write what is [20](20_policies.md#who-may-write-what) | One Cedar `permit` or `forbid`. A source that does not vet is 400 `invalid` with a hint. `PUT` stores the next version, `DELETE` retires; 409 on a retired one. Answers `{id: "pol_…", version, source, effect, action, path?, principal?, written_by, written_at, created_by, created_at, retired_at?, retired_by?, kept_by?}`; `kept_by` is the shorthand that keeps it, such as `takes_from:agent:x` |
| `GET /policies/{id}?history=`, `GET /policies?under=&writer=&retired=&history=` | what the caller wrote, what is on a path it may read, and what names no path; else 404 | `history` adds `history: [{version, source, by, at}]`, newest first |

## A session may claim an agent when

its account is the agent's owner (managing the owning `svc:` is not enough:
sign in as it), the agent is one of the session's `agents`, and the session is live.
A session is live while the database's clock saw it, in a claim poll or a
lease renewal, within the last 120 seconds, and it was not ended on purpose.
A session that was only unseen is live again when seen. A claim through an
ended session answers 409 `session_ended`.

## The run contract

The command starts in a new empty folder with `STAFET_URL`, `STAFET_TOKEN` (the
attempt token), `STAFET_TASK`, `STAFET_AGENT`, and `STAFET_PROXY_<NAME>` or the value itself
per credential, and `STAFET_PACKAGE`, the agent's package folder, when it has a
`source`. The task's thread, with each message marked as instructions or
data, is on standard input and in the file `STAFET_BRIEF` names: the root
whole, then the newest replies whose text fits in 256 KB, with one line
saying how many earlier ones were left out
([13_runner.md](13_runner.md#the-brief)). Exit 0
completes with the last 16 KB of standard output as the result, unless the
agent already settled the task itself. Exit 75 (`EX_TEMPFAIL`) releases it.
Anything else fails it with `retry`.
