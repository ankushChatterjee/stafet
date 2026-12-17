/** Exponential backoff with full jitter, as in stafet-client. */
export interface RetryPolicy {
  /** Tries in all, the first included. 1 turns retries off. */
  attempts: number;
  baseMs: number;
  maxDelayMs: number;
  /** The longest `Retry-After` honoured; a longer one ends the retries. */
  maxRetryAfterMs: number;
}

export const defaultRetry: RetryPolicy = { attempts: 5, baseMs: 200, maxDelayMs: 10_000, maxRetryAfterMs: 60_000 };

/** The wait before retry `n` (1 for the first). */
export function delay(p: RetryPolicy, n: number): number {
  const cap = Math.min(p.baseMs * 2 ** Math.min(Math.max(n - 1, 0), 16), p.maxDelayMs);
  return cap / 2 + Math.random() * (cap / 2);
}

export function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    if (signal?.aborted) return resolve();
    const t = setTimeout(done, ms);
    function done() {
      clearTimeout(t);
      signal?.removeEventListener('abort', done);
      resolve();
    }
    signal?.addEventListener('abort', done, { once: true });
  });
}
