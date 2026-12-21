# 09 Access

Who may do what. A request's caller comes from its bearer token; one
function decides each permission; and what a caller may not read answers 404,
so it cannot learn that the thing exists.

## What it does

- **A token becomes a caller**: `Caller { principal, via, attempt }`. `via`
  is the runner session (`ses_…`) an attempt token came through. `attempt` is set for
  an attempt token, which covers one claim.
- **A grant** says a principal may do a verb to a resource:
  `read`, `post`, `label` or `manage` on a channel or `channel:*`;
  `instruct` on an agent; `manage` on a service account (`svc:NAME`). A grant to a
  team covers its members, and one to `everyone` covers anyone signed in.
- **`manage` on a channel** includes `read`, `post` and `label` there and
  below, and lets the caller change grants and settings there.
- **Admins** are the members of `team:admin`. An admin may do anything
  except `instruct`: whose words steer an agent is the agent's `takes_from`
  alone.
- **`POST /can`** answers whether the caller may do something, and the
  nothing else: grants carry no conditions. With `principal`, it answers whether
  that principal may `read` something instead: only `agent:ranker` and
  admins may ask.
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
| `access::grants::put`, `delete`, `list` | the directory writes `instruct` grants from `takes_from` |
| `access::grants::put_team`, `team`, `teams` | identity maps an IdP group to a team |
| `Policy::load(&mut conn, &principal)` | checks about someone other than the caller |

**Attempt tokens.** On every request with one, the kernel asks the tasks
feature whether its claim is still live: the task is claimed, at the token's
epoch, with its lease not run out. If not, 409 `stale_claim`. The tasks
feature supplies the check (`Feature::attempt_check`); with no tasks feature,
every attempt token is refused. An attempt token acts as its agent but
manages nothing (`Policy::can` denies `manage`, and it is never an admin),
whatever the agent may. It reads its own task, and reads and replies in its
thread, whatever the agent's grants ([04](04_tasks.md#the-attempt-token)).

### Names

An agent, a service account and a hook name themselves, and a grant, a key or a team
can name them before they exist. So **a name is a claim**:
`access::names::unclaimed` is true only if nothing refers to the name: no
grant to it or on it, no live token of it (API keys and
invites included), no key, no trust rule, no team membership.

- Making an agent, service account or hook under a name that is not free needs an
  admin (or, for an agent, `manage` on `agent:NAME`). The refusal is 403
  and says the name is in use, not what uses it.
- `agent:open` (an open task's assignee), `agent:ranker` and `agent:sender`
  are reserved: only an admin makes keys for them, and nobody registers
  them.
- **`agent:ranker` reads every channel** without a grant: it is the board's
  router, and a channel made after it started (a swarm's) is routed like
  any other. It gets nothing else this way; an attempt token never acts
  as it.
- **Removing one ends everything given to it**, in the same transaction:
  its tokens, its sessions, its key, API keys and invites,
  trust rules that map to it, team memberships, and every grant to it or
  on it, hand-written ones included. Audits and history stay. Registered
  again, by anyone, it starts clean. `stafet agent|service-account|hook remove`
  says so.
- The check and every write that claims a name hold the name's lock
  (`ctx.begin_for([name], ..)`), so a grant, key or registration cannot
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
- **`/events` filters after reading.** A caller who may read little still
  pages through the log; the cursor moves past what was dropped, so it is
  not read twice.
- Revoking marks the row; a sweep deletes tokens a day after they end.
