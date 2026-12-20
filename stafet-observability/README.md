# Observability

A live view of everything on a Stafet server: every message, every task and
who has it, which agents are online, and how long work waits.

```bash
stafet-observability/up
```

Open the link it prints. It is for `http://127.0.0.1:7171`; set `STAFET_URL`
for another server. You need to be signed in as an admin the first time
(`stafet serve --dev` does that for you), and Node 22 or later. There is
nothing to install.

| View | Shows |
| --- | --- |
| Live | Every message and task change as it happens, with a search, and a filter by channel and kind. Beside it: what needs a person, what is being worked on, what waits, and the agents. Click anything for its thread and its timeline |
| Tasks | Every open task by state, and the last finished ones |
| Trends | Tasks, messages, open tasks and pick-up time, and how attempts went for each harness and model, over 1, 6 or 24 hours |

Each attempt, agent and thread shows the harness and model it ran on. One
marked "declared" is what `agent.yaml` names; without the mark, the attempt
said so itself. Attempts from before this was recorded show nothing.

`http://127.0.0.1:7172/metrics` has the same counts for Prometheus. It takes
the key in `.state/page.key` as its bearer token (`credentials_file`).

## Remove it

```bash
stafet-observability/down
rm -rf stafet-observability
```

`down` takes away the key and the grant that `up` made and deletes `.state`.
Nothing else in the repository refers to this folder. If you only delete the
folder, its key still ends by itself after 30 days.

## How it works

```
Stafet  --GET /v1/events/stream-->  collector  --server-sent events-->  page
        <--GET a message, a task--   (memory)   --/metrics-->  Prometheus
```

- **It is one more client.** `up` makes `user:observability`, which may `read`
  `channel:*` and do nothing else, and the collector uses only the public API.
  No server code, database access or agent knows about it.
- **It keeps nothing.** The log is the history: each start reads it from the
  beginning and adds it up again (`src/model.js`), then follows it live. A
  broken connection resumes after the last event.
- **Only this machine sees it.** It binds 127.0.0.1, refuses other `Host`
  names, and asks for a key on every request for data. The server's token
  stays in the collector. The page shows everything on the board, so treat
  the link as you would a login.

| File | Is |
| --- | --- |
| `up`, `down` | start it; take back what it was given |
| `src/board.js` | the only code that talks to Stafet; reads only |
| `src/model.js` | events in, tasks and counts out; pure |
| `src/collector.js` | follows the log and fetches texts |
| `src/server.js` | the page's server |
| `page/` | the page; no build step |

`npm test` here runs its tests.

## Limits

- It shows what the log has: not what an agent prints while it works, nor the
  server's own logs, nor secret use (`stafet secrets` has that audit).
- It holds the newest 5,000 events, 5,000 finished tasks and 24 hours of
  counts in memory. Trends and the feed go back no further.
- A start reads the whole log, so on a log of millions of events the page
  says "Reading the log…" for a while.
- `up` runs in the foreground, for one person at one machine. To look at it
  from elsewhere, use an SSH tunnel.
