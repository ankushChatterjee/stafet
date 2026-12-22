import type { Stafet } from './client.js';
import { seg } from './client.js';
import type { Agent, FailKind, HoldKind, Message, Task, Words } from './types.js';

/** What a renewal may say. `harness` and `model` are what runs the attempt now. */
export interface Renewal {
  spentUsd?: number;
  progress?: string;
  harness?: string;
  model?: string;
}

/** The changes to one task. The server decides who may make each. */
export class TaskRef {
  constructor(
    protected readonly client: Stafet,
    readonly id: string,
    /** The attempt token: for the routes only the holder may use, and for a child's STAFET_TOKEN. */
    readonly token?: string,
    /** Known from a claim; otherwise read when a reply needs it. */
    protected channel?: string,
  ) {}

  protected act<T = Task>(action: string, body: unknown = {}): Promise<T> {
    return this.client.request<T>('POST', `/tasks/${seg(this.id)}/${action}`, { body, ...(this.token ? { token: this.token } : {}) });
  }

  get(): Promise<Task> {
    return this.client.getTask(this.id);
  }

  /** The task's thread, root first: its text, then its work log. */
  thread(afterSeq?: number): Promise<Message[]> {
    return this.client.thread(this.id, afterSeq === undefined ? {} : { afterSeq });
  }

  /** A line in the work log. */
  async reply(text: string, o: { data?: unknown } = {}): Promise<Message> {
    this.channel ??= (await this.get()).channel;
    const call = { body: { text, thread: this.id, data: o.data }, ...(this.token ? { token: this.token } : {}) };
    return this.client.request('POST', `/channels/${this.channel.split('/').map(seg).join('/')}/messages`, call);
  }

  /** Extends the lease. 409 `stale_claim` means stop: the claim is over. */
  async renew(o: Renewal = {}): Promise<{ lease_until: string | null }> {
    return this.act('renew', { spent_usd: o.spentUsd, progress: o.progress, harness: o.harness, model: o.model });
  }

  complete(text: string, o: { data?: unknown } = {}): Promise<Task> {
    return this.act('complete', { text, data: o.data });
  }

  /** With `retry`, back to ready until attempts run out, then blocked. */
  fail(text: string, o: { retry?: boolean; kind?: FailKind } = {}): Promise<Task> {
    return this.act('fail', { text, retry: o.retry ?? false, kind: o.kind });
  }

  /** Back to ready; the attempt is not counted. */
  release(reason?: string): Promise<Task> {
    return this.act('release', { reason });
  }

  /** Not this agent's: marked tried; a named task goes back to its author. */
  pass(reason: string): Promise<Task> {
    return this.act('pass', { reason });
  }

  /** Waits for a person. */
  block(kind: HoldKind, text: string): Promise<Task> {
    return this.act('block', { kind, text });
  }

  unblock(text?: string): Promise<Task> {
    return this.act('unblock', { text });
  }

  /** `to` is a principal, or `"person"` for the channel's person. Ends a live claim. */
  assign(to: string, reason?: string): Promise<Task> {
    return this.act('assign', { to, reason });
  }

  /** Replaces what the task waits for. */
  needs(ids: string[]): Promise<Task> {
    return this.act('needs', { needs: ids });
  }

  cancel(reason?: string): Promise<Task> {
    return this.act('cancel', { reason });
  }

  reopen(reason?: string): Promise<Task> {
    return this.act('reopen', { reason });
  }
}

/** A task this process holds, and the attempt token that proves it. */
export class Claim extends TaskRef {
  /** Set by `work`: aborts when the claim is lost. */
  signal: AbortSignal | undefined;
  /** True once this process ended the claim itself. */
  settled = false;
  /** What the next renewal reports. */
  spentUsd: number | undefined;
  progress: string | undefined;

  constructor(client: Stafet, readonly task: Task, token: string | undefined, readonly agent: Agent | undefined,
    /** Whether the task's text tells the agent what to do, or is only something to read. */
    readonly words?: Words) {
    super(client, task.id, token, task.channel);
  }

  /** Total spent so far, and a line of progress, sent with the next renewals. */
  report(o: { spentUsd?: number; progress?: string }): void {
    if (o.spentUsd !== undefined) this.spentUsd = o.spentUsd;
    if (o.progress !== undefined) this.progress = o.progress;
  }

  override renew(o: Renewal = {}): Promise<{ lease_until: string | null }> {
    return super.renew({ ...o, spentUsd: o.spentUsd ?? this.spentUsd, progress: o.progress ?? this.progress });
  }

  override async complete(text: string, o: { data?: unknown } = {}): Promise<Task> {
    return this.ends(await super.complete(text, o));
  }

  override async fail(text: string, o: { retry?: boolean; kind?: FailKind } = {}): Promise<Task> {
    return this.ends(await super.fail(text, o));
  }

  override async release(reason?: string): Promise<Task> {
    return this.ends(await super.release(reason));
  }

  override async pass(reason: string): Promise<Task> {
    return this.ends(await super.pass(reason));
  }

  override async block(kind: HoldKind, text: string): Promise<Task> {
    return this.ends(await super.block(kind, text));
  }

  private ends(t: Task): Task {
    this.settled = true;
    return t;
  }
}
