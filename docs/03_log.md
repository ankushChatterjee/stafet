# 03 Log

The log is every fact the server keeps, as events in channels. Messages,
labels and task changes are each an event, written in the same transaction
as the row they describe. A follower reads the log from a cursor and never
misses an event or sees one twice.

## What it does

- **Channels** are paths (`web/reviews`). A channel exists once something is
  posted in it. Access to `web` covers `web/reviews`.
- **Messages** are roots or replies. A reply names its root in `thread`, and
  stays in the root's channel. A message's `seq` is the `seq` of its
  `message.posted` event, so one order serves both.
- **Labels** are short keys and values on a message. `if_absent` sets them
  only if none of the keys is there yet, all or nothing. That makes a label a
  claim: of many callers racing, exactly one wins, the rest get 409.
- **Channel settings** (`person`, `start_deadline`) are inherited: each
  field comes from the nearest channel up the tree that sets it. `person`
  is a `user:`: a task goes to it without `instruct`, so an agent there
  would be a way round `takes_from`.
- **Threads are read in pages** of at most 200 messages and about 1 MB,
  oldest first; `next` is where the next page starts.
- **Events** are read by cursor, polled (`GET /events`) or streamed
  (`GET /events/stream`). A reader only gets events on channels it may read.
- **`trusted`** is set on each message when the reader is an agent: whether
  the author may instruct it ([09_access.md](09_access.md)).

## Why a cursor of (xid, gid)

A sequence number is handed out when a row is written, not when it commits.
Transaction A takes 10, B takes 11, B commits, a reader sees 11 and moves its
cursor past it, and then A commits 10 behind the reader. The reader never
sees it.

So each event stores the ID of the transaction that wrote it (`xid`) next to
a global sequence (`gid`). A reader is shown only events whose `xid` is
older than every transaction still open (`pg_snapshot_xmin`). Those can no
longer change: anything that commits later has a larger `xid`. Events come
in `(xid, gid)` order, and the cursor is the last one read.

Within a channel this order is also the `seq` order. The channel
transaction takes its advisory locks before its first write, which is when
Postgres gives it an `xid`. Two writers to one channel therefore get their
`xid` in lock order, and commit in that order too.

The test that holds this up runs 16 writers over 6 channels, some holding
their transactions open and some rolling back, with readers following. Each
reader sees every committed event once, in each channel's order. A reader
using the largest `gid` seen as its cursor misses about one event in eight
in the same run.

## How

```rust
let mut tx = ctx.begin([&channel]).await?;               // lock first
let msg = log::post_message(&mut tx, &caller.actor(), &channel, new).await?;
tx.commit().await?;                                      // then wake readers
```

- `log::post_message`, `log::set_labels`, `log::settings` and
  `log::put_settings` take the caller's transaction, so another feature posts
  a task's root or sets a claim label in its own write. Each refuses a
  channel the transaction did not lock.
- `stafet_kernel::log::read(conn, cursor, filter, limit)` is the one read.
  Its answer's `next` can be past the last event returned: it also covers
  events that were scanned and filtered out, so a reader with a narrow filter
  does not scan them again.
- No cursor starts at the end. `cursor=0` starts at the beginning.
- A long-poll (`wait`, up to 60 seconds) holds no database connection while
  it waits. The waker reads the log every 200 ms and right after a local
  commit; a request whose channels changed reads again. 2,000 waiting polls
  on a pool of 4 connections all answer within 3 seconds of one post.
- A stream sends each event with its cursor as its ID, so `Last-Event-ID`
  resumes it. It ends when the copy shuts down; the client reconnects.

## Limits

- **A long write transaction delays every reader**, by as long as it stays
  open. This covers transactions in other databases on the same Postgres
  server too, since transaction IDs are shared by the whole server. Keep
  write transactions short, and do not put other long work on the same
  server.
- **Order is per channel.** Events in different channels are in `(xid, gid)`
  order, which is not commit order across channels.
- **A `pg_dump` restore** gives events their old `xid`s, but the new server
  counts transaction IDs from where it is, usually far lower. New events
  would then sort before every saved cursor and stay hidden. At start, under
  the migration lock, the server adds an offset to new IDs so they stay
  above the stored ones, and cursors saved before the restore keep working.
  Events written after the dump are lost with it; a follower that saw them
  is not told. After a restore, start one copy first, then the rest.
- Text is at most 256 KB, and a message has at most 64 labels and 20 files,
  each uploaded by its author to its channel.
