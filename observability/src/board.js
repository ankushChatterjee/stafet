// The only code that talks to a Stafet server: reads, with one token, over
// the public API. There is no write in it.

import { setTimeout as sleep } from 'node:timers/promises';

// The server sends a comment every 15 s; silence past this is a dead line.
const SILENCE = 45_000;

export class Refused extends Error {
  constructor(status, body) {
    super(body?.error?.message ?? `the server answered ${status}`);
    this.status = status;
  }
}

export class Board {
  constructor(url, token) {
    this.url = url.replace(/\/+$/, '');
    this.headers = { authorization: `Bearer ${token}` };
  }

  async get(path) {
    const r = await fetch(`${this.url}/v1${path}`, { headers: this.headers, redirect: 'error', signal: AbortSignal.timeout(20_000) });
    const body = await r.json().catch(() => null);
    if (!r.ok) throw new Refused(r.status, body);
    return body;
  }

  /** Whether the server and its database answer, and how fast. */
  async ready() {
    const from = performance.now();
    try {
      const r = await fetch(`${this.url}/readyz`, { redirect: 'error', signal: AbortSignal.timeout(4000) });
      return { ready: r.ok, ready_ms: performance.now() - from };
    } catch {
      return { ready: false, ready_ms: null };
    }
  }

  /**
   * Every event from the start of the log, then live, until `signal`.
   * A broken connection resumes after the last event seen. `status` hears
   * `true` when connected, or `false` and why not.
   */
  async *follow(signal, status = () => {}) {
    let cursor = '0';
    let wait = 500;
    while (!signal.aborted) {
      const quiet = new AbortController();
      let timer;
      const alive = () => {
        clearTimeout(timer);
        timer = setTimeout(() => quiet.abort(), SILENCE);
      };
      try {
        alive();
        const r = await fetch(`${this.url}/v1/events/stream?cursor=${encodeURIComponent(cursor)}`, {
          headers: this.headers, redirect: 'error', signal: AbortSignal.any([signal, quiet.signal]),
        });
        if (!r.ok) throw new Refused(r.status, await r.json().catch(() => null));
        status(true);
        wait = 500;
        for await (const e of parse(r.body, alive)) {
          cursor = e.cursor;
          yield e;
        }
        status(false, 'the server closed the stream');
      } catch (e) {
        if (signal.aborted) return;
        status(false, e instanceof Refused ? e.message : 'the server does not answer');
      } finally {
        clearTimeout(timer);
        quiet.abort();
      }
      await sleep(wait, null, { signal }).catch(() => {});
      wait = Math.min(wait * 2, 10_000);
    }
  }
}

/** The JSON in each server-sent event's data. */
async function* parse(body, alive) {
  const text = new TextDecoder();
  let buf = '';
  for await (const chunk of body) {
    alive();
    buf += text.decode(chunk, { stream: true });
    const parts = buf.split('\n\n');
    buf = parts.pop();
    for (const p of parts) {
      const data = p.split('\n').filter((l) => l.startsWith('data:')).map((l) => l.slice(5).trimStart()).join('\n');
      if (data) yield JSON.parse(data);
    }
  }
}
