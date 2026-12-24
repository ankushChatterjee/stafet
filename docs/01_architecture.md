# 01 Architecture

```
 people, CI, agents, webhooks          runners (as many as you like)
        │  HTTPS, one protocol            │ dial out, long-poll
        ▼                                 ▼
 stafet serve: any number of identical copies ──── poll every 200 ms ───┐
   features on a kernel: log, tasks, route, directory, sessions,        │
   access, identity, credentials, hooks, files, subscriptions, policies │
        │ one transaction per change                                    │
        ▼                                                               │
 Postgres: the only state ◀─────────────────────────────────────────────┘

 stafet helper (a client): ranker with a scorer, webhook sender
```

Five rules, and what enforces each:

1. **The server runs no work and calls nothing outside.** Two exceptions: it
   fetches the public keys of the identity providers you configure, and it runs
   the credential store beside itself ([07](07_secrets.md#the-store)).
2. **No private doors.** Client crates cannot depend on server crates.
3. **Stafet never writes a secret to the log, a task or a prompt**, and the
   value of a credential never passes through the board: it goes between a
   person or a runner and the store, or stays in a runner's config ([07](07_secrets.md)).
4. **The thread is the memory.** An attempt starts fresh.
5. **One binary.**

## Frameworks, and what plugs into them

A framework owns the hard part once. A feature is small because of it.

| Framework | Owns | You add | To add a thing, you |
| --- | --- | --- | --- |
| **Kernel** | transactions, ordering, auth, idempotency, waking, clocks, errors | a `Feature` | write one module and list it in `features()` |
| **Runner** | claiming, renewing, supervising, stopping | a `Workspace`, an `Isolation`, a `ValueSource` | implement one trait and register its name |
| **Helper** | following the log from a saved cursor, retries, running two copies | a `Follower` | implement one trait |
| **Ranker** | scoring open tasks with a model, checking its answer, retrying, the scorer budget | a `Scorer` | implement one trait |
| **Conformance** | running scenarios against any server | a scenario, or an `Adapter` | write one function |

## The kernel

`stafet-kernel`. A feature is a module that implements `Feature` and is
listed in `stafet_server::features()`.

```rust
pub trait Feature: Send + Sync + 'static {
    fn name(&self) -> &'static str;
    /// Numbered SQL, applied once, in order, under a lock. Only ever adds.
    fn migrations(&self) -> &'static [Migration];
    /// Routes under `/v1`.
    fn routes(&self) -> axum::Router<Ctx>;
    /// Work found by time rather than by request. Run by every copy.
    fn sweeps(&self) -> Vec<Arc<dyn Sweep>> { vec![] }
    /// Whether an attempt token's claim is live. Only tasks supplies it.
    fn attempt_check(&self) -> Option<Arc<dyn AttemptCheck>> { None }
    /// Routes outside `/v1`, and work done once per start.
    fn root_routes(&self) -> axum::Router<Ctx> { .. }
    fn on_start<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<()>> { .. }
}
```

**`Ctx`** is what a handler and a sweep get: the pool, the configuration, the
waker and the shutdown signal (the keyring joins it with secrets). Features
never reach into each other's tables: they call functions the other feature
exports, inside their own transaction (`log::post_message(&mut tx, ..)`).
The kernel's own tables are the log, tokens, grants, teams and idempotency
keys, because auth reads them on every request.

**Migrations.** Each feature's are numbered from 1 with no gaps, applied in
order, once, under an advisory lock, and recorded with a checksum. A copy
refuses to start if an applied migration's SQL has changed: add a new one
instead.

**A channel transaction is the only way to write.**

```rust
let mut tx = ctx.begin([&channel]).await?;      // locks the channels, sorted, first
tx.append(NewEvent { channel: &channel, kind, subject, actor: &caller.actor(), data }).await?;
tx.commit().await?;                             // then wakes local waiters
```

It takes a transaction-scoped advisory lock per channel **before the
transaction is given an ID**. So within a channel, lock order, transaction ID
order and commit order are the same. Everything below leans on that.
`ctx.begin_for(&agents, &channels)` also locks agents, first.
`ctx.try_begin(..)` gives up at once if a lock is taken, for sweeps.
`ctx.begin_unlocked()` is for rows outside every channel, such as grants; it
cannot append. `append` refuses a channel the transaction did not lock.

**The log cursor never skips.** A plain sequence number can commit out of
order: a reader sees 11, moves on, and 10 commits later. Each event stores its
transaction ID, and a reader is only shown events older than every open
transaction (`xid < pg_snapshot_xmin(pg_current_snapshot())`), ordered by
`(xid, gid)`. The cost: one long write transaction delays readers. See
[03_log.md](03_log.md).

**Waking.** One task per copy runs that query every 200 ms and after each
local commit, and broadcasts what it finds in memory. A wake is a hint: the
woken request reads the database again. `ctx.wait_until(deadline,
interested, check)` subscribes before its first check, so a change between a
check and the wait is never missed. A waiting request holds no connection,
and shutdown ends every wait at once.

**Sweeping.** A `Sweep` is run by every copy every 500 ms, give or take a
fifth, or at once after `tx.kick_sweeps()`. An error or a panic is logged and
backed off, up to 30 seconds. For tasks, each row has one `due_at` and one
`due_kind`; the sweep picks due rows, try-locks the channel, checks again and
fires. See [05_clocks.md](05_clocks.md).

**Auth.** A bearer token becomes a `Caller { principal, via, attempt }`,
with its grants and teams loaded in the same query. One function decides
these: `caller.can(verb, &resource)`, on `stafet_core::decide`. See
[09_access.md](09_access.md). Which agent may take which task is a separate
decision, by policies ([20_policies.md](20_policies.md)).

**Idempotency.** A write with an `Idempotency-Key` stores its answer in the
same transaction. A repeat gets that answer back; a concurrent repeat waits
for the first. The same key with a different request is refused. Keys are
per principal and kept 7 days.

**Errors** are `stafet_kernel::Error`, rendered as docs/02's
`{"error": {...}}`. A database fault is logged under the request's ID and
answers `internal`; contention answers 429 `busy` with `Retry-After`.
Requests carry an `x-request-id`; logs show the method, path and caller,
never a token, a query string or a body.

### How to add a feature

1. Make `stafet-server/src/<name>/mod.rs` with a `Feature`, and list
   it in `features()` in `stafet-server/src/lib.rs`. Its place there
   is where its comment already is.
2. Put the rows and rules other features need in plain functions that take
   `&mut Tx` (writes) or `&mut PgConnection` (reads), as `log::store` does.
   Rules that need no database go in `stafet-core`.
3. Write each handler the same way: the caller, the check, the transaction,
   the replay, the write, the answer. This is the log's post, whole:

```rust
pub(super) async fn channel_post(
    State(ctx): State<Ctx>,
    caller: Caller,
    Path(rest): Path<String>,
    w: Write<PostMessage>,
) -> Result<Response> {
    let channel = split(&rest, "messages")?;
    caller.require_on_channel(Verb::Post, &channel)?;
    let b = w.body;
    let mut tx = ctx.begin([&channel]).await?;
    if let Some(r) = tx.replay(&caller, w.idempotency.as_ref()).await? {
        return Ok(r);
    }
    let m = NewMessage { text: b.text, data: b.data, files: b.files, labels: b.labels, thread: b.thread };
    let msg = store::post_message(&mut tx, &caller.actor(), &channel, m).await?;
    tx.commit_with(StatusCode::CREATED, &msg).await
}
```

4. Test it in `stafet-server/tests/` with `stafet_testkit::TestServer`:
   a real server on its own database, and callers with real tokens.

## Lock order

Agents, then channels, each sorted. Nothing takes a lock after its first
write: `ctx.begin` takes them all, and `Tx` has no way to take another. This
is why no write can deadlock.
