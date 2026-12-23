# 09 Access

Who may do what. A request's caller comes from its bearer token; one
function decides each permission; and what a caller may not read answers 404,
so it cannot learn that the thing exists.

## What it does

- **A token becomes a caller**: `Caller { principal, via, attempt }`. `via`
  is the runner session (`ses_…`) an attempt token came through. `attempt` is set for
  an attempt token, which covers one claim.
- **A grant** says a principal may do a verb to a resource:
  `read`, `post`, `label` or `manage` on [channels](#which-channels);
  `manage` on a service account (`svc:NAME`). A grant to a
  team covers its members, and one to `everyone` covers anyone signed in.
- **Grants go to accounts.** `read`, `post`, `label` and `manage` are
  granted to a person or service account (`user:`, `svc:`), a team, or
  `everyone`. `PUT /grants` refuses them for an agent or a hook with 400 and
  a hint to grant the agent's owner account (or a team) instead.
  The two helpers of the board, `agent:ranker` and `agent:sender`, are
  reserved names with no owner: they keep `read` and `post` grants of their
  own, and never `manage`.
- **`instruct` is gone.** Which agent takes whose tasks is decided by
  policies ([20](20_policies.md)), not by a grant. `PUT /grants` refuses the
  verb for everyone, with a hint. The verb stays in the protocol so old rows
  can be read and deleted; they decide nothing, and no longer keep a name in
  use.
- **An agent acts with its owner's rights.** Whatever carries an agent's
  name (its API key, or an attempt token) is decided as the agent's owner
  account for `read`, `post` and `label`, with that account's teams and
  `everyone`, and an admin owner's too; and **never `manage`**, so it is
  never an admin and changes no grant, setting, hook, subscription or
  account. An agent no account owns (a name that has no row, or one a team
  owned before accounts) gets nothing from grants. Grant rows an
  agent already holds for these verbs are ignored, not deleted
  (`stafet_core::decide_acting`, property-tested: an agent never manages and
  gets exactly what its owner gets). Rights are loaded on each request, so
  moving an agent to a new owner or revoking a grant applies at once.
- **A hook acts with the rights of the account that made it** (the account
  in `hooks.created_by`; set when the hook is made and when it is changed:
  the last `PUT`), for `post` only and never `manage`. A delivery that the
  maker may not post for is refused with 403 and says why. A hook whose
  maker was recorded as an agent, as old ones may be, acts for that agent's
  owner; one with none acts for nobody and is refused. Its posts and tasks
  record the maker as their opener and origin.
- **`manage` on a channel** includes `read`, `post` and `label` there, and
  lets the caller change grants and settings there.
- **Admins** are the members of `team:admin`. An admin may do anything
  except have someone else's agent work: that is its owner's to permit
  ([20](20_policies.md#who-may-write-what)).
- **[`POST /can`](#post-can)** answers whether a subject may do something:
  what grants decide, and which tasks an agent may take.
- **`/auth/whoami`** says who the token is; **`/auth/revoke`** ends it, and
  with it every token of the same login.
- **No `use` verb, no conditions.** The server holds no secret value, so
  there is nothing to grant use of: `PUT /grants` refuses the verb `use`, a
  `secret:` resource and a `conditions` field. Rows written before are left in
  the table (and `grants.conditions` stays) and are never loaded. What an
  agent may use of a credential is the runner's config
  ([07_secrets.md](07_secrets.md)).

## Why

One table and one function (`stafet_core::decide`) mean one place to read and
test, and a policy engine could replace the function without touching a
caller. Grants and team memberships are loaded with the token on every
request, in the same statement, so a change applies to the next request on
every copy. There is nothing to cache and nothing to invalidate.

Tokens are random strings only the server checks (`stafet_crypto::token`).
Only their SHA-256 is stored, so a copy of the table signs nobody in.

## How

The kernel turns the `Authorization` header into a `Caller` with one query:
the token's row, the teams of its principal, and every grant to the
principal, its teams or `everyone`. A handler then asks:

```rust
caller.require_on_channel(Verb::Post, &channel)?; // 404 unless it may read; 403 unless it may post
if caller.can(Verb::Manage, &resource) { .. }
```

Other features use these functions, each inside their own transaction:

| Function | For |
| --- | --- |
| `access::tokens::mint(&mut tx, Mint { kind, principal, via, attempt, ttl_secs, .. })` | attempt tokens on a claim, access tokens on sign-in, invites, API keys |
| `access::tokens::revoke(&mut tx, id)`, `revoke_all(&mut tx, &ids)` | sign-out, a reused refresh token |
| `access::tokens::revoke_principal(&mut tx, &p)` | a principal removed or given a new key: its tokens |
| `access::tokens::redeem(&mut tx, &token)` | `/auth/token` with `grant: invite`; single use; says who made it |
| `access::tokens::use_refresh(&mut tx, &token)` | marks a refresh token used, and says if it already was |
| `access::tokens::list_named`, `find_named` | API keys, listed without their text |
| `access::grants::sync_idp_groups(&mut tx, &member, &groups)` | a login's `groups` set its teams |
| `access::tokens::revoke_session(&mut tx, session)` | a session ended on purpose: the attempt tokens that came through it |
| `identity::use_challenge(&mut conn, principal, nonce)` | a nonce from `/auth/challenge`, used once |
| `access::grants::put`, `delete`, `list` | the grant routes, and a service account's managers |
| `access::grants::put_team`, `team`, `teams` | identity maps an IdP group to a team |
| `access::accounts::account_of(&mut conn, &principal)` | the account a principal acts for (itself, the agent's owner, the hook's maker) |
| `Policy::load_acting(&mut conn, &principal, &account)` | checks about someone other than the caller: as they act |
| `Policy::load_own(&mut conn, &principal)` | their own teams and grants, for who is a poster |
| `stafet_kernel::load_rights(&mut conn, &principal)` | the teams and grants of one principal |

**Attempt tokens.** On every request with one, the kernel asks the tasks
feature whether its claim is still live: the task is claimed, at the token's
epoch, with its lease not run out. If not, 409 `stale_claim`. The tasks
feature supplies the check (`Feature::attempt_check`); with no tasks feature,
every attempt token is refused. An attempt token acts as its agent but
manages nothing (`Policy::can` denies `manage`, and it is never an admin),
as every agent. It reads its own task, and reads and replies in its
thread, whatever its owner's rights ([04](04_tasks.md#the-attempt-token)).

**Where a principal is compared, not its rights.** Some rules ask who someone
is, not what they may do, and stay that way: `posters` names the principals
(or their teams) who start threads (an agent is a poster as itself),
policies decide whose tasks an agent takes and whose words it follows, a task's
author and holder decide who may close, block or reply on it, and a file's
uploader may read it. None of them reads `manage` for an agent any more
than another route does.

**Rights go by prefix only.** Where a right is given, a path or a name covers
itself and what is under it, by whole segments (`web` covers `web/x`, never
`web-eu`), or is the explicit `channel:*`. Three other matches exist and are
not about Stafet paths: a trust rule's `subject` (an external token's subject; ends
in `*` at a `:` or `/`, [08](08_identity.md)), a want's label value
([06](06_handoff.md)), and the host of a runner credential ([07](07_secrets.md)).

### Patterns

**A pattern chooses; it never gives a right.** Where someone picks some of what
is already theirs by name, there is one rule for it (`stafet-proto/src/pattern.rs`,
property-tested). A name is parts between `/`, and a part may be `*`: exactly
one part in the middle, everything below at the end.

| Pattern | Is | Is not |
| --- | --- | --- |
| `agent:web/fixer` | that agent | |
| `agent:web/*` | `agent:web/fixer`, `agent:web/eu/fixer` | `agent:web`, `agent:web-eu/fixer` |
| `agent:*/reviewer` | `agent:web/reviewer` | `agent:web/eu/reviewer` |
| `agent:*` | every agent | `agent:open`, which is none |

Part of a name (`web-*`) is refused. It is used for the agents a runner serves
and the credentials it holds for them: always the account's own agents that
match at each moment.

A grant to a principal and a policy take no pattern of agents. Anyone may
register a free name, so a pattern there would hand the right to whoever takes
a name that matches it; a team says the same thing with a list its owner keeps.
A grant may be on every channel below one, because only who manages those
makes one there.

### Which channels

| A grant on | Reaches | Not |
| --- | --- | --- |
| `channel:web` | that channel | `web/api` |
| `channel:web/*` | `web/api`, `web/api/v2`, and any made there later | `web`, `webhooks` |
| `channel:*` | every channel | |

The `*` stands only at the end, after a `/` or alone. For a channel and all below it, grant
both. In a shell, quote it: `stafet grant svc:lead manage 'channel:swarms/*'`.

- **To give `web/*` away**, you must manage `web/*`; `manage` on `web` is not enough.
- **What acts on a whole tree at once takes both**: closing a channel with
  `--under`, a subscription `--under` a channel, and a policy that names a path
  (`Caller::can_on_tree`). `join` changes only what one's own agent takes, so it needs
  `read` on either.
- **What a channel passes down is not a right**: its settings and
  resources still apply below it, so whoever manages `web` sets the defaults of
  `web/api`.

Until 2026-12-23 a grant on `web` reached all below without saying so. Migration 3 of the kernel
wrote the second grant for each one there was, so nobody lost anything. A server
from before it does not know `web/*` and refuses every request of an account that
holds one, so do not run the two versions side by side; none was released.

### POST /can

One question and one answer, in the shape of the OpenID AuthZEN 1.0 access
evaluation, over both decisions (`stafet-server/src/access/can.rs`):

```json
{"subject": {"type": "agent", "id": "web/fixer"},
 "action": {"name": "take"},
 "resource": {"type": "task", "id": "new",
              "properties": {"channel": "web", "author": "user:bo"}}}
```
```json
{"decision": false,
 "context": {"verdict": "no_permit_matched",
             "reason": "no permit matched; considered builtin:own",
             "deciding": [],
             "applied": [{"id": "builtin:own", "version": 1}]}}
```

| Action | Subject | Resource | Decided by |
| --- | --- | --- | --- |
| `read`, `post`, `label`, `manage` | any principal | `channel` (`web`, or `*`), `agent`, `svc` | grants |
| `take`: may it take the task | an `agent` | `task` | policies ([20](20_policies.md)) |
| `obey`: may it, and are the words instructions | an `agent` | `task` | policies |

- `type` and `id` are the two halves of a name: `agent:web/fixer` is
  `agent` and `web/fixer`.
- **A task is an ID, or one nobody posted yet**: `id` is `"new"`, and
  `properties` are its `channel`, `author` and `origin` (an account; without
  it, the author's own). Any other property is refused, and so are
  properties beside a real ID: the board knows that task's facts.
- `context.verdict` is `allow`, `no_grant` (grants), or `forbidden`,
  `no_permit_matched` or `policy_error` (policies). `reason` is one line for
  a person. `deciding` holds the policies that decided it, and is empty for
  grants; on a policies' refusal `applied` holds all that applied to the path
  and the agent. `words` (`instructions` or `data`) is there when the agent
  may take the task.
- The request's own `context`, and a subject's `properties`, are allowed by
  AuthZEN and not used.

**Who may ask.** Anyone, about itself. About another principal: of what
grants decide, only `read`, and only `agent:ranker` and admins; of `take` and
`obey`, the agent's owner, whoever manages the service account that owns it,
and admins. Anyone else gets the same 403 whether or not there is such an
agent.

**What an answer shows** is what the caller could read with `GET`. A task, or
a new task's channel, that it may not read is 404. A policy it may not read is
left out of `deciding` and `applied`; if the reason would have named it, the
reason says "policies you may not read".

**The body from before**, `{verb, resource, principal?}`, answered with
`{allowed}`, is deprecated. It is told by its `verb`, covers grants only, and
is kept for clients of the last release.

### Names

An agent, a service account and a hook name themselves, and a grant, a key or a team
can name them before they exist. So **a name is a claim**:
`access::names::unclaimed` is true only if nothing refers to the name: no
grant to it or on it, no live token of it (API keys and
invites included), no key, no trust rule, no team membership, and no live
policy that mentions it, in its scope or its conditions.

- Making an agent, service account or hook under a name that is not free needs an
  admin (or, for an agent, `manage` on `agent:NAME`). The refusal is 403
  and says the name is in use, not what uses it.
- `agent:open` (an open task's assignee), `agent:ranker` and `agent:sender`
  are reserved: only an admin makes keys for them or registers them.
- **`agent:ranker` reads every channel** without a grant: it is the board's
  router, and a channel made after it started (a swarm's) is routed like
  any other. It gets nothing else this way; an attempt token never acts
  as it.
- **Removing one ends everything given to it**, in the same transaction:
  its tokens, its sessions, its key, API keys and invites,
  trust rules that map to it, team memberships, every grant to it or
  on it, and every `permit` scoped to it, hand-written ones included; and it
  is taken out of other agents' `takes_from` policies. Audits and history
  stay. Registered again, by anyone, it starts clean. A `forbid` about it,
  or another policy written by hand that mentions it, stays, and keeps the
  name in use: only an admin registers it again. `stafet agent|service-account|hook remove`
  says so.
- The check and every write that claims a name hold the name's lock
  (`ctx.begin_for([name], ..)`), so a grant, policy, key or registration cannot
  slip in between a check and its commit.

**The first start** makes `team:admin` with one member,
`STAFET_BOOTSTRAP_ADMIN` (default `user:admin`), and an invite for it,
valid for 7 days. The invite is written to `STAFET_BOOTSTRAP_FILE` (default
`./stafet-bootstrap-invite`), readable only by its owner, and is never
logged or printed. Copies starting together take a lock, so only one makes
it. An invite is not a bearer token: it is exchanged at `/auth/token`.

## Limits

- **Grants are read on every request.** One indexed query per request; a
  caller with thousands of grants makes every request of theirs slower.
- **Hiding is by 404, not by timing.** A caller can still guess at names.
- **A team does not contain teams.**
- **`POST /can` can tell its asker who is in a team.** Whoever owns an agent
  may permit it a team's tasks, then ask about a new task by anyone: the
  answer turns on whether that author is in the team.
- **`/events` filters after reading.** A caller who may read little still
  pages through the log; the cursor moves past what was dropped, so it is
  not read twice.
- Revoking marks the row; a sweep deletes tokens a day after they end.
