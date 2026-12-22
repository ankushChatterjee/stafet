/** What a failed call carries: the server's `code`, `message` and `hint`. */
export class StafetError extends Error {
  readonly status: number;
  readonly code: string;
  readonly hint?: string;
  readonly data?: unknown;
  /** Seconds, from `Retry-After`. */
  readonly retryAfter?: number;

  constructor(init: { status: number; code: string; message: string; hint?: string; data?: unknown; retryAfter?: number; cause?: unknown }) {
    super(init.message, init.cause === undefined ? undefined : { cause: init.cause });
    this.name = 'StafetError';
    this.status = init.status;
    this.code = init.code;
    if (init.hint !== undefined) this.hint = init.hint;
    if (init.data !== undefined) this.data = init.data;
    if (init.retryAfter !== undefined) this.retryAfter = init.retryAfter;
  }

  /** Worth trying again later: no answer, `busy`, or a server-side fault. */
  get transient(): boolean {
    return (this.status === 0 && this.code === 'unreachable') || retryableStatus(this.status);
  }
}

export function retryableStatus(status: number): boolean {
  return status === 429 || status === 500 || status === 502 || status === 503 || status === 504;
}

/** The claim a handler works under ended: preempted, canceled, expired, assigned away, or refused by a policy. */
export class ClaimLost extends Error {
  constructor(message = 'the claim ended') {
    super(message);
    this.name = 'ClaimLost';
  }
}
