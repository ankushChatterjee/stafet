import type { Stafet } from './client.js';
import { StafetError } from './errors.js';
import { defaultRetry, delay, sleep } from './retry.js';
import type { EventQuery, StafetEvent } from './types.js';

const DEFAULT_WAIT = 30;

/**
 * Long-polls `GET /events` and yields each event once. After a failure that
 * is worth repeating it waits and reads again from the same cursor, so a
 * drop loses nothing and repeats nothing. Anything else is thrown.
 */
export class Follower implements AsyncIterable<StafetEvent> {
  /** Where the next read starts: the last event yielded, or the page's end. Save it to resume later. */
  cursor: string | undefined;
  private readonly query: EventQuery;
  private readonly signal: AbortSignal | undefined;

  constructor(private readonly client: Stafet, q: EventQuery & { signal?: AbortSignal }) {
    const { signal, ...rest } = q;
    this.query = { wait: DEFAULT_WAIT, ...rest };
    this.signal = signal;
    this.cursor = rest.cursor;
  }

  async *[Symbol.asyncIterator](): AsyncGenerator<StafetEvent> {
    let failures = 0;
    while (!this.signal?.aborted) {
      let page;
      try {
        page = await this.client.events({ ...this.query, ...(this.cursor ? { cursor: this.cursor } : {}), ...(this.signal ? { signal: this.signal } : {}) });
        failures = 0;
      } catch (e) {
        if (this.signal?.aborted) return;
        if (!(e instanceof StafetError) || !e.transient) throw e;
        await sleep(delay(defaultRetry, ++failures), this.signal);
        continue;
      }
      for (const ev of page.events) {
        this.cursor = ev.cursor;
        yield ev;
      }
      this.cursor = page.cursor;
    }
  }
}
