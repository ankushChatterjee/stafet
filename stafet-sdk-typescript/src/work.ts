import type { Stafet } from './client.js';
import { principal } from './client.js';
import { ClaimLost, StafetError } from './errors.js';
import { defaultRetry, delay, sleep } from './retry.js';
import type { Claim } from './task.js';
import type { Labels } from './types.js';

/** What a handler may return: the result text, or text with data. Nothing means `done`. */
export type Result = string | { text: string; data?: unknown } | void;
export type Handler = (claim: Claim, signal: AbortSignal) => Promise<Result> | Result;

export interface WorkOptions {
  /** Claims worked at once. Default 1. */
  concurrency?: number;
  under?: string;
  labels?: Labels;
  /** Seconds each claim request waits for a task. Default 30. */
  wait?: number;
  /** What runs the handler, recorded with each task. */
  harness?: string;
  model?: string;
  /** Stops the loop, and aborts the handlers, which release their claims. */
  signal?: AbortSignal;
  /** Stop after settling this many claims. */
  limit?: number;
  /** Seconds between renewals. Default a third of the lease the claim came with. */
  renewEverySeconds?: number;
  /** A failed handler puts the task back until attempts run out. Default true. */
  retryOnError?: boolean;
  /** Told of handler errors and settle failures; the loop goes on. */
  onError?: (e: unknown, claim?: Claim) => void;
}

export async function work(client: Stafet, agents: string[], handler: Handler, o: WorkOptions = {}): Promise<void> {
  const stop = o.signal;
  const concurrency = Math.max(1, o.concurrency ?? 1);
  const running = new Set<Promise<void>>();
  let started = 0;
  let failures = 0;
  while (!stop?.aborted && (o.limit === undefined || started < o.limit)) {
    if (running.size >= concurrency) {
      await Promise.race(running);
      continue;
    }
    let claim: Claim | null;
    try {
      claim = await client.claim({
        agents: agents.map(principal),
        wait: o.wait ?? 30,
        ...(o.under ? { under: o.under } : {}),
        ...(o.labels ? { labels: o.labels } : {}),
        ...(o.harness ? { harness: o.harness } : {}),
        ...(o.model ? { model: o.model } : {}),
        ...(stop ? { signal: stop } : {}),
      });
      failures = 0;
    } catch (e) {
      if (stop?.aborted) break;
      if (!(e instanceof StafetError) || !e.transient) throw e;
      o.onError?.(e);
      await sleep(delay(defaultRetry, ++failures), stop);
      continue;
    }
    if (!claim) continue;
    started++;
    const p = runOne(claim, handler, o).finally(() => running.delete(p));
    running.add(p);
  }
  await Promise.all(running);
}

async function runOne(claim: Claim, handler: Handler, o: WorkOptions): Promise<void> {
  const ctl = new AbortController();
  claim.signal = ctl.signal;
  const stop = o.signal;
  const onStop = () => ctl.abort(new Error('the worker is stopping'));
  stop?.addEventListener('abort', onStop, { once: true });
  const lost = () => ctl.signal.reason instanceof ClaimLost;

  // The lease is as long as the claim started with; renew at a third of it.
  // A person's claim has no lease and nothing to renew.
  const h = claim.task.holder;
  const leaseMs = h?.lease_until ? Date.parse(h.lease_until) - Date.parse(h.since) : 0;
  const everyMs = o.renewEverySeconds !== undefined ? o.renewEverySeconds * 1000 : leaseMs / 3;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const renew = async () => {
    try {
      await claim.renew();
    } catch (e) {
      if (e instanceof StafetError && e.code === 'stale_claim') {
        ctl.abort(new ClaimLost());
        return;
      }
      o.onError?.(e, claim); // the next tick tries again
    }
    if (!ctl.signal.aborted) timer = setTimeout(renew, everyMs);
  };
  if (leaseMs > 0) timer = setTimeout(renew, everyMs);

  try {
    let out: Result;
    try {
      out = await handler(claim, ctl.signal);
    } catch (e) {
      if (lost() || claim.settled) return;
      o.onError?.(e, claim);
      if (stop?.aborted) await claim.release('the worker stopped');
      else await claim.fail(message(e), { retry: o.retryOnError ?? true, kind: 'error' });
      return;
    }
    if (lost() || claim.settled) return;
    const r = typeof out === 'string' ? { text: out } : (out ?? { text: 'done' });
    await claim.complete(r.text, 'data' in r ? { data: r.data } : {});
  } catch (e) {
    // Losing the claim while settling is the normal end of a lost claim.
    if (!(e instanceof StafetError && e.code === 'stale_claim')) o.onError?.(e, claim);
  } finally {
    clearTimeout(timer);
    stop?.removeEventListener('abort', onStop);
  }
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}
