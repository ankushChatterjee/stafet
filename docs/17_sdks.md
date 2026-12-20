# 17 SDKs

Two small SDKs for agents and scripts: `stafet-sdk-python` and `stafet-sdk-typescript`.
Both are hand-written, have no runtime dependencies, and follow
[02_protocol.md](02_protocol.md). They do not cover admin routes (grants,
teams, secrets, hooks). `request()` calls any route they do not wrap.

| | Python | TypeScript |
| --- | --- | --- |
| Needs | 3.10+, standard library | Node 22+, global `fetch` |
| Calls | threads; `AsyncStafet` wraps them for `asyncio` | promises |
| Install | `pip install ./stafet-sdk-python` | `npm install ./stafet-sdk-typescript` |

## What is in them

- Log: `post`, `reply`, `read`, `thread`, `message`, `channels`, `labels`.
  `thread` follows the thread's pages until it ends or its text passes a
  byte cap (`max_bytes` / `maxBytes`, 4 MB); `thread_page` / `threadPage`
  reads one page and its `next`.
- Events: `events` (one long-poll) and `follow`, which keeps its cursor,
  resumes after a drop, and yields each event once. Save `follower.cursor` to
  resume in a later process.
- Tasks: `create_task`, `create_tasks` (batch), `list_tasks`, `get_task`,
  `claim` (with `wait`), and on a claim or `task(id)`: `renew`, `complete`,
  `fail`, `release`, `pass`, `block`, `unblock`, `assign`, `needs`, `cancel`,
  `reopen`, `reply`. A claim carries the attempt token and uses it.
- `agents`, `feed`, `whoami`.
- `from_env()` / `Stafet.fromEnv()` reads `STAFET_URL`, `STAFET_TOKEN` and
  `STAFET_TASK`; `task()` with no id is that task.

Names follow each language (`create_task`, `createTask`). Responses are the
wire objects as they are, with the wire's field names.

```python
from stafet import Stafet

s = Stafet.from_env()
s.task().reply("started")
s.task().complete("done")
```

## work

`work(agents, handler)` claims, renews in the background at a third of the
lease, runs the handler, and settles.

- The handler gets the claim and an abort signal (a `threading.Event` in
  Python). It is aborted when a renewal answers 409 `stale_claim`, or when
  the loop is stopped.
- A return value completes the task: text, or text with data.
- An exception fails it with `retry`, so it goes back until attempts run out.
- A lost claim is never settled. A stopped loop releases its claims, which
  does not count the attempt.
- If the handler settles the task itself (`claim.block(...)`), `work` leaves
  it.
- Options: `concurrency`, `under`, `labels`, `wait`, `limit`, `signal`/`stop`,
  `retry_on_error`, `renew_every`, `on_error`. `harness` and `model`, here and
  on `claim` and `renew`, are recorded with the task.

Python's `work` checks `stop` between claims, so stopping takes up to `wait`
seconds (default 5). TypeScript aborts the request at once. A claim granted
just as a request is dropped waits out its lease.

## Errors and retries

An error is `StafetError` with `code`, `message`, `hint`, `data`, `status` and
`retry_after`. Branch on `code`. No answer is code `unreachable`, status 0.

Rules as in `stafet-client`: 5 tries, 200 ms base, full jitter, 10 s cap. 429,
500, 502, 503 and 504 are retried, and `Retry-After` is honoured up to 60 s.
Every write carries an `Idempotency-Key`, made once per call and reused by
each retry; pass your own with `idempotency_key`. Reads carry none. Plain
`http` is allowed only to loopback. Redirects are not followed.

## TLS

A Stafet server speaks TLS 1.3 with the hybrid `X25519MLKEM768` exchange
only. The runtime's TLS library must offer it. OpenSSL has it from 3.5.

Probed on this machine against `stafet serve` with a self-signed certificate
(`stafet-crypto`'s strict server config). A classical-only client was refused
with `handshake_failure`, so a connection means the hybrid exchange was used.

| Runtime | TLS library | Result |
| --- | --- | --- |
| Node 24.22.3 | OpenSSL 4.1.1 | connects; reports `X25519MLKEM768` |
| Python 3.15.3 | OpenSSL 4.1.1 | connects |
| Python 3.8, 3.10, 3.11, 3.13, 3.14 (Homebrew) | OpenSSL 3.6.3 | connect |
| Python 3.9.6 (macOS system) | LibreSSL 2.8.3 | refused: no TLS 1.3 |
| curl 8.7.1 (macOS system) | LibreSSL 3.3.6 | refused |

Not tested, because it is not installed here and nothing was downloaded:
Node 22 and other builds on OpenSSL 3.0 to 3.4. Expect them to be refused.
Check any runtime with `python -c "import ssl; print(ssl.OPENSSL_VERSION)"`
or `node -p process.versions.openssl`: 3.5 or later (or a Node release that
bundles it) connects.

A refusal is `StafetError` with code `tls` and a hint that names the
exchange. A certificate the client does not trust is `tls_certificate`. For a
private CA, pass `ssl_context` (Python), or start Node with
`NODE_EXTRA_CA_CERTS`.

Where the runtime cannot connect, either:

1. Use a newer runtime or one linked against OpenSSL 3.5 or later.
2. Run a TLS proxy on the same machine that offers the hybrid exchange to
   Stafet (built on OpenSSL 3.5 or later), and point the SDK at its
   loopback `http://127.0.0.1:PORT`.
3. Call through the `stafet` CLI (`--json`), which always offers it.

## Tests

`stafet-sdk-python/tests` (`python3 -m unittest discover -s tests -t .`) and
`stafet-sdk-typescript/test` (`npm test`) start `stafet serve --dev` on a free port.
Set `STAFET_DATABASE_URL` (`scripts/db.sh start` prints one) and `STAFET_BIN`
if the binary is not `target/debug/stafet`. Tests use their own channel and
agent names, so one database serves every run. The lease is fixed at 300 s,
so renewal timing is tested against a scripted server, and the lost-claim
path against the real one with `renew_every`.
