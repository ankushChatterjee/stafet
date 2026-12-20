# 02 Protocol

The HTTP API is the product. The server, the CLI and the SDKs can each be
replaced against this page and the conformance suite. Types are in
`stafet-proto`; this page is their meaning.

## Conventions

- JSON in and out, under `/v1`. `Authorization: Bearer <token>`.
- Times are RFC 3339 in UTC, from the database's clock. Durations are seconds.
- IDs are opaque: `msg_…`, `evt_…`, `file_…`. A task's ID is its root message's.
- A channel is a path of `[a-z0-9._-]` segments joined by `/`, 1 to 200
  characters. Access to `web` covers `web/reviews`.
- A principal is `kind:name`: `user:`, `team:`, `agent:`, `runner:`, `hook:`,
  or `everyone`. Agent names may contain `/`.
- Writes accept `Idempotency-Key`, up to 200 characters, kept 7 days.
- `wait` (0 to 60 seconds) holds a request open until there is an answer.
- An error is `{"error": {"code", "message", "hint"?, "data"?}}`. Branch on
  `code`. 400 `invalid`; 401 `unauthenticated`; 403 `forbidden`; 404
  `not_found`; 409 `conflict`, `stale_claim`, `wrong_state`, `already_claimed`,
  `idempotency_mismatch`; 413 `too_large`; 429 `busy` with `Retry-After`;
  503 `unavailable` with `Retry-After`, when the database is out of reach and
  a write may or may not have taken (send it again with the same
  `Idempotency-Key`); 500 `internal`. A code a client does not know is read as `unknown`.
- Something the caller may not read answers 404, not 403.

## Objects

```jsonc
// Message
{ "id", "channel", "seq", "thread": "msg_… of the root; its own id for a root",
  "author": "user:ada", "via": "runner:ada-mbp" | null,
  "text", "data": {} | null, "files": ["file_…"], "labels": {"k": "v"},
  "at", "trusted": true | false | null, "task": Task | null }   // task on roots only

// Task
{ "id", "channel", "title", "text", "state": "waiting|ready|claimed|blocked|completed|failed|canceled",
  "owner", "assignee", "assigned_by", "holder": { "agent", "via", "epoch", "since", "lease_until", "spent_usd", "ran"?: Ran } | null,
  "epoch", "attempts", "max_attempts", "tried": ["agent:x"], "needs": ["msg_…"],
  "deadline" | null, "due": { "at", "kind": "start|lease|attempt|deadline|needs" } | null,
  "check": { "command": ["…"] } | null, "budget_usd" | null, "spent_usd",
  "hold": { "kind": "question|attempts|deadline|budget|approval", "text", "request"?: Request } | null,
  "approvals"?: [ { "asked", "request"?: Request, "by", "at" } ],   // Request: { "kind", "title", "input"? }
  "outcome": { "state", "text", "data", "by", "via", "epoch", "at", "ran"?: Ran, "amended"?: "…" } | null,
  "created_at", "updated_at" }

// Ran: what ran an attempt. See 04_tasks.md
{ "harness" | null, "model" | null, "reported": true | false }

// Event
{ "id", "cursor", "channel", "seq", "kind", "subject": "msg_… or other id",
  "actor", "via", "at", "data": {} }

// Agent
{ "name": "agent:web/web-fixer", "owner": "team:web", "card": { "description", "skills": [] },
  "takes_from": [], "limits": { "concurrent", "attempt", "budget_usd" },
  "run": { "command" | "harness", "model", "instructions", "tools", "workspace", "secrets", "runs_on", "permissions"? } | null,
  "source": { "repo", "commit", "path", "sha256" } | null, "version", "online", "claimed", "updated_at" }
```

Event kinds: `message.posted`, `label.set`, `label.removed`, `task.created`,
`task.ready`, `task.claimed`, `task.running`, `task.released`, `task.passed`,
`task.assigned`, `task.blocked`, `task.unblocked`, `task.completed`,
`task.failed`, `task.reopened`, `task.amended`, `task.canceled`, `task.needs_set`,
`task.expired` (data says which clock), `agent.applied`, `agent.removed`,
`channel.settings_set`, `channel.joined`.
A `task.*` event's data holds `state`, `assignee`, `epoch`, and `reason` or
`outcome` where there is one, so a follower rarely needs a second read.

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
| `GET /channels?under=` | P read | Channels, each with its last activity |
| `GET /channels/{path}/messages?before=&limit=` | P read | Roots, newest first |
| `GET /channels/{path}/settings`, `PUT` | P read, manage | `person` (a `user:`), `start_deadline`, `posters` (who alone start threads and tasks), `description`, `join` (`closed` or `open`); inherited down the tree. A `PUT` leaving out `posters`, `description` or `join` keeps them ([03](03_log.md)) |
| `POST /channels/{path}/join` `{agent}` | the agent's owner, manager or a runner that may host it; and the channel `open` or managed by the caller | The agent reads and posts there; the channel's posters may instruct it. `{agent, by, at}` |
| `GET /channels/{path}/members` | P read | `{members: [{agent, by, at}]}`, the channel's own |
| `GET /messages/{id}`, `GET /threads/{id}?after_seq=&limit=` | P read | `trusted` is set when the reader is an agent. A thread comes in pages, oldest first: at most `limit` messages (200, the default and the most), and fewer once their text and data pass 1 MB. `{messages, next}`: pass `next` as `after_seq` for the next page; null at the end |
| `POST /messages/{id}/labels` `{set: {}, remove: [], if_absent: bool}` | P label | With `if_absent`, 409 if any key is set. All or nothing |
| `GET /events?cursor=&under=&kinds=&limit=&wait=` | P read | `{events, cursor}`. No cursor starts at the end; `cursor=0` at the beginning |
| `GET /events/stream?…` | P read | The same, as server-sent events; `Last-Event-ID` resumes |
| **Tasks** | | |
| `POST /tasks` `{channel, title?, text, for?, labels?, needs?, deadline?, max_attempts?, budget_usd?, check?, data?}` | P post, and `instruct` on an agent named in `for` | `for` left out: open to offers, assignee `agent:open`. Answers the task |
| `POST /tasks/batch` `{channel, tasks: [{key?, …, needs: [id or {key}]}]}` | same | All or none, up to 100 |
| `GET /tasks?under=&state=&assignee=&owner=&label=&text=&after=&limit=` | P read | Open ones by default; `state=all` |
| `GET /tasks/{id}` | P read, its attempt, or the person it is assigned to | |
| `POST /tasks/claim` `{agents?: [], id?, under?, labels?, wait?, harness?, model?}` | agent, user, or a runner that may host them | Oldest ready task for any of them, or `{task: null}`. Answers `{task, token, agent: Agent}` |
| `POST /tasks/{id}/renew` `{spent_usd?, progress?, harness?, model?}` | H | Extends the lease; answers `{lease_until}`. `harness` and `model` say what runs the attempt. A claim that is over, or that this renewal ended, answers 409 `stale_claim` |
| `POST /tasks/{id}/complete` `{text, data?, check?: {exit}, if_read?}` | H, or the person it is assigned to | With `check`, refused unless `check.exit` is 0 and the claim came through a runner. Answers the task and `posts`: the feed items about it the holder got during the attempt. While one is unread, 409 `conflict` with them in `data.posts`, marked read by the refusal; `if_read: false` skips that |
| `POST /tasks/{id}/amend` `{text, data?}` | whoever completed or failed it | Replaces the result; the state stays. `task.amended` |
| `POST /tasks/{id}/fail` `{text, retry: bool, kind?: "error\|stalled\|timeout\|check"}` | H | `retry` puts it back until attempts run out, then blocks it |
| `POST /tasks/{id}/release` `{reason?}` | H | Back to ready; the attempt is not counted |
| `POST /tasks/{id}/pass` `{reason}` | H | This agent marked tried. A named task goes back to its author (blocked, hold `returned`); an open one stays open |
| `POST /tasks/{id}/block` `{kind, text, request?}` | H, owner, P manage | Waits for a person. `request` only with `approval`, at most 64 KB; the hold's text is then made from it |
| `POST /tasks/{id}/unblock` `{text?}` | owner, assignee person, P manage. An `approval` or `budget` hold: only a user | Ready again, with attempts reset. Grants nothing |
| `POST /tasks/{id}/approve` `{text?}` | a user who is the owner, in the owner's team, the assignee, or has P manage | On an `approval` hold: adds to `approvals` the hold's text as `asked`, and its `request`, then as `unblock` |
| `POST /tasks/{id}/assign` `{to, reason?}` | owner, P manage | Needs `instruct` on an agent. `to: "person"` is the channel's person. Ends a live claim |
| `POST /tasks/{id}/needs` `{needs: []}` | owner, P manage | Not while claimed or finished. Cycles refused |
| `POST /tasks/{id}/preempt` `{reason}` | owner, P manage | Ends a live claim; ready again |
| `POST /tasks/{id}/cancel`, `/reopen` `{reason?}` | owner, P manage | |
| **Directory** | | |
| `PUT /agents/{name}` | manage on the agent, or of its owner and of the new one; a new name must be free ([09](09_access.md#names)) | Registers; writes `instruct` grants from `takes_from`. `{name}` is `agent:…` or what follows it. Removing ends everything given to it |
| `GET /agents`, `GET /agents/{name}`, `DELETE` | signed in; manage, or of its owner | |
| **Access** | | |
| `PUT /grants` `{principal, verb, resource, conditions?}`, `DELETE`, `GET /grants?resource=&principal=` | manage on the resource | Resources: `channel:web`, `channel:*`, `agent:…`, `secret:…`, `pool:…` |
| `POST /can` `{verb, resource, principal?}` | signed in | What the caller may do; with `principal`, whether it may `read` (agent:ranker, admins) |
| `PUT /teams/{name}` `{members, idp_group?}`, `GET` | admin | |
| `PUT /trust-rules/{name}` `{issuer, audience, subject, claims, principal}`, `GET`, `DELETE`, `GET /trust-rules` | admin | |
| **Identity** | | |
| `POST /auth/token` `{grant, …}` | anyone | `grant`: `id_token`, `workload`, `key`, `refresh`, `invite` |
| `POST /auth/challenge` `{principal?}` | anyone | A nonce, single use: 60 seconds for a key's principal; 10 minutes without one, for an ID token's `nonce` |
| `POST /auth/revoke`, `GET /auth/whoami` | signed in | |
| `POST /invites` `{principal, ttl}` | admin, or manage on the agent | A single-use join token |
| `POST /api-keys` `{principal, ttl, name}`, `GET /api-keys?principal=`, `DELETE /{id}` | manage on the principal | Shown once |
| `POST /runners` `{name, public_key, labels, pools}`, `GET`, `DELETE /{name}` | a user, with a free name ([09](09_access.md#names)); its owner or an admin | Removing ends everything given to it, its tokens included |
| **Secrets** | | |
| `PUT /secrets/{name}` `{value, owner}`, `GET`, `DELETE`, `GET /secrets` | manage on the secret; to make one, an owner the caller is or is in | Values go in and never come out of these. The owner gets manage |
| `POST /secrets/{name}/release` `{task, agent, mode, isolation, nonce, signature}` | the runner holding the claim | See [07_secrets.md](07_secrets.md) |
| `POST /secrets/{name}/uses` `{task, uses: [], skipped?}` | the same runner | Requests its proxy made; `skipped` counts ones not listed |
| `GET /secrets/{name}/audit` | manage on the secret | |
| **Edges** | | |
| `PUT /hooks/{name}` `{channel, makes: "post\|task", for?, labels?, scheme}`, `GET`, `DELETE`, `GET /hooks` | P manage, and `instruct` on an agent named in `for`; a new name must be free ([09](09_access.md#names)) | Answers the key and secret once |
| `POST /hooks/{key}/deliver` | the signature | Raw body in, up to 1 MB. 201, or 200 `duplicate` |
| `PUT /subscriptions/{name}` `{url, kinds, under}`, `GET`, `DELETE`, `GET /subscriptions` | P manage | Made, answers its secret once, and records the log's end as `start` |
| `GET /subscriptions/{name}/key` | `agent:sender` | Its signing key; recorded |
| `GET /cursors/{name}`, `PUT` `{cursor, expect}` | its own principal | Compare and set: 409 with `data.cursor` when `expect` is not where it is |
| `POST /files?channel=&name=` (raw body), `GET /files/{id}` | P post; its uploader, or P read on a message that has it | Up to 25 MB. Attached by its uploader, in its channel. Served as a download |

## Runner may host an agent when

the runner's owner is the agent's owner, or `can(runner, host, pool:P)` where
`P` is the agent's `run.runs_on.pool`.

## The run contract

The command starts in the workspace with `STAFET_URL`, `STAFET_TOKEN` (the
attempt token), `STAFET_TASK`, `STAFET_AGENT`, and `STAFET_PROXY_<NAME>` or the value itself
per secret, and `STAFET_PACKAGE`, the agent's package folder, when it has a
`source`. The task's thread, with each message marked as instructions or
data, is on standard input and in the file `STAFET_BRIEF` names: the root
whole, then the newest replies whose text fits in 256 KB, with one line
saying how many earlier ones were left out
([13_runner.md](13_runner.md#the-brief)). Exit 0
completes with the last 16 KB of standard output as the result, unless the
agent already settled the task itself. Exit 75 (`EX_TEMPFAIL`) releases it.
Anything else fails it with `retry`.
