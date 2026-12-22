import { ClaimLost, StafetError, retryableStatus } from './errors.js';
import { Follower } from './follow.js';
import { type RetryPolicy, defaultRetry, delay, sleep } from './retry.js';
import { Claim, TaskRef } from './task.js';
import type {
  Agent, BatchTask, ChannelSummary, ClaimQuery, EventQuery, FeedItem, Labels, Message, NewTask, StafetEvent, Words,
  Task, TaskPage, TaskQuery, WhoAmI,
} from './types.js';
import { type Handler, type WorkOptions, work } from './work.js';

export interface Options {
  /** The server's base URL, without `/v1`. */
  url: string;
  /** A bearer token, or a function that gives the current one. */
  token?: string | (() => string | Promise<string>);
  /** For tests, or a proxy. Defaults to the global `fetch`. */
  fetch?: typeof fetch;
  retry?: Partial<RetryPolicy>;
  /** How long a request may take beyond its own `wait`. Default 30. */
  timeoutSeconds?: number;
  /** Allow plain http to a host that is not loopback. Tokens then travel in the clear. */
  insecureHttp?: boolean;
}

export interface Write {
  /** Reused across retries. Generated when left out. */
  idempotencyKey?: string;
  signal?: AbortSignal;
}

export interface CallOptions extends Write {
  query?: Record<string, unknown>;
  body?: unknown;
  /** Sent instead of the client's own token: an attempt token. */
  token?: string;
  /** Seconds the server holds the request open; the timeout grows by it. */
  wait?: number;
}

export class Stafet {
  readonly url: string;
  /** From `STAFET_TASK`: the task this process was started to work on. */
  readonly taskId: string | undefined;
  private readonly token: Options['token'];

  private readonly fetchFn: typeof fetch;
  private readonly retry: RetryPolicy;
  private readonly timeoutMs: number;

  constructor(opts: Options & { taskId?: string }) {
    this.url = parseBase(opts.url, opts.insecureHttp ?? false);
    this.token = opts.token;
    this.fetchFn = opts.fetch ?? ((...a) => fetch(...a));
    this.retry = { ...defaultRetry, ...opts.retry };
    this.timeoutMs = (opts.timeoutSeconds ?? 30) * 1000;
    this.taskId = opts.taskId;
  }

  /** `STAFET_URL`, `STAFET_TOKEN` and `STAFET_TASK`, as a run's environment sets them. */
  static fromEnv(env: Record<string, string | undefined> = process.env): Stafet {
    const url = env.STAFET_URL;
    const token = env.STAFET_TOKEN;
    if (!url) throw config('STAFET_URL is not set');
    if (!token) throw config('STAFET_TOKEN is not set');
    return new Stafet({ url, token, ...(env.STAFET_TASK ? { taskId: env.STAFET_TASK } : {}) });
  }

  // ---- the log ----

  whoami(): Promise<WhoAmI> {
    return this.request('GET', '/auth/whoami');
  }

  /** A new root post. */
  post(channel: string, text: string, o: Write & { data?: unknown; labels?: Labels; files?: string[] } = {}): Promise<Message> {
    return this.request('POST', `/channels/${path(channel)}/messages`, { ...pick(o), body: { text, data: o.data, labels: o.labels, files: o.files } });
  }

  /** A reply in the thread whose root is `thread`. */
  reply(channel: string, thread: string, text: string, o: Write & { data?: unknown; labels?: Labels; files?: string[] } = {}): Promise<Message> {
    return this.request('POST', `/channels/${path(channel)}/messages`, { ...pick(o), body: { text, thread, data: o.data, labels: o.labels, files: o.files } });
  }

  /** A channel's roots, newest first. `before` is a `seq`. */
  async read(channel: string, o: { before?: number; limit?: number; signal?: AbortSignal } = {}): Promise<Message[]> {
    const r = await this.request<{ messages: Message[] }>('GET', `/channels/${path(channel)}/messages`, { query: { before: o.before, limit: o.limit }, ...pick(o) });
    return r.messages;
  }

  /** One page of a thread, root first. `next` is the `afterSeq` of the next page, or null at the end. */
  threadPage(id: string, o: { afterSeq?: number; limit?: number; signal?: AbortSignal } = {}): Promise<{ messages: Message[]; next: number | null }> {
    return this.request('GET', `/threads/${seg(id)}`, { query: { after_seq: o.afterSeq, limit: o.limit }, ...pick(o) });
  }

  /** A thread, root first, page after page until it ends or its text passes `maxBytes` (4 MB). */
  async thread(id: string, o: { afterSeq?: number; maxBytes?: number; signal?: AbortSignal } = {}): Promise<Message[]> {
    const out: Message[] = [];
    let after: number | null = o.afterSeq ?? 0;
    let size = 0;
    while (after !== null && size < (o.maxBytes ?? 4 << 20)) {
      const page: { messages: Message[]; next?: number | null } = await this.threadPage(id, { afterSeq: after, ...pick(o) });
      out.push(...page.messages);
      size += page.messages.reduce((n, m) => n + (m.text ?? '').length, 0);
      after = page.next ?? null;
    }
    return out;
  }

  message(id: string): Promise<Message> {
    return this.request('GET', `/messages/${seg(id)}`);
  }

  async channels(o: { under?: string } = {}): Promise<ChannelSummary[]> {
    const r = await this.request<{ channels: ChannelSummary[] }>('GET', '/channels', { query: { under: o.under } });
    return r.channels;
  }

  /** Sets and removes labels in one step. With `ifAbsent`, 409 if a key is already set. */
  labels(id: string, change: { set?: Labels; remove?: string[]; ifAbsent?: boolean } & Write): Promise<Message> {
    return this.request('POST', `/messages/${seg(id)}/labels`, {
      ...pick(change),
      body: { set: change.set, remove: change.remove, if_absent: change.ifAbsent },
    });
  }

  /** One long-poll of `GET /events`. For a loop that resumes by itself, use [`follow`]. */
  events(q: EventQuery & { signal?: AbortSignal } = {}): Promise<{ events: StafetEvent[]; cursor: string }> {
    const { signal, ...rest } = q;
    return this.request('GET', '/events', {
      query: { ...rest, kinds: rest.kinds?.join(',') },
      ...(rest.wait !== undefined ? { wait: rest.wait } : {}),
      ...(signal ? { signal } : {}),
    });
  }

  /**
   * Events, as an async iterable that keeps its cursor and picks up where it
   * left off after a drop. Read `follower.cursor` to save the place.
   */
  follow(q: EventQuery & { signal?: AbortSignal } = {}): Follower {
    return new Follower(this, q);
  }

  // ---- tasks ----

  createTask(t: NewTask, o: Write = {}): Promise<Task> {
    return this.request('POST', '/tasks', { ...pick(o), body: t });
  }

  /** All or none, up to 100. */
  createTasks(channel: string, tasks: BatchTask[], o: Write = {}): Promise<TaskPage> {
    return this.request('POST', '/tasks/batch', { ...pick(o), body: { channel, tasks } });
  }

  listTasks(q: TaskQuery & { signal?: AbortSignal } = {}): Promise<TaskPage> {
    const { signal, ...rest } = q;
    return this.request('GET', '/tasks', { query: rest, ...(signal ? { signal } : {}) });
  }

  getTask(id: string): Promise<Task> {
    return this.request('GET', `/tasks/${seg(id)}`);
  }

  /** A handle for the changes to one task. Without `id`, the one in `STAFET_TASK`. */
  task(id?: string): TaskRef {
    const t = id ?? this.taskId;
    if (!t) throw config('no task: pass an id, or set STAFET_TASK');
    return new TaskRef(this, t);
  }

  /**
   * Claims the oldest ready task for `agents` (or the caller), waiting up to
   * `wait` seconds. `null` when nothing was ready. The claim carries the
   * attempt token and acts with it.
   */
  async claim(q: ClaimQuery & { signal?: AbortSignal } = {}): Promise<Claim | null> {
    const { signal, wait, agents, ...rest } = q;
    const r = await this.request<{ task: Task | null; token?: string | null; agent?: Agent | null; words?: Words | null }>('POST', '/tasks/claim', {
      body: { ...rest, agents: agents?.map(principal), wait },
      ...(wait !== undefined ? { wait } : {}),
      ...(signal ? { signal } : {}),
    });
    return r.task ? new Claim(this, r.task, r.token ?? undefined, r.agent ?? undefined, r.words ?? undefined) : null;
  }

  /**
   * Claims, renews in the background at a third of the lease, runs
   * `handler`, and settles. The handler's signal aborts when the claim is
   * lost or the loop is stopped. Resolves when `signal` aborts or `limit`
   * claims have been settled.
   */
  work(agents: string[], handler: Handler, o: WorkOptions = {}): Promise<void> {
    return work(this, agents, handler, o);
  }

  // ---- directory and feed ----

  async agents(): Promise<Agent[]> {
    const r = await this.request<{ agents: Agent[] }>('GET', '/agents');
    return r.agents;
  }

  /**
   * An agent's For You feed: tasks offered to it, then posts that may
   * change its work, urgent first. The agent is the caller when left out.
   */
  async feed(agent?: string, o: { all?: boolean; wait?: number } = {}): Promise<FeedItem[]> {
    const who = agent ?? (await this.whoami()).principal;
    const q = new URLSearchParams();
    if (o.all) q.set('all', 'true');
    if (o.wait !== undefined) q.set('wait', String(o.wait));
    const path = `/feeds/${who.split('/').map(encodeURIComponent).join('/')}${q.size ? `?${q}` : ''}`;
    return (await this.request<{ items: FeedItem[] }>('GET', path)).items;
  }

  /** Marks one feed item read. */
  async readItem(id: number): Promise<void> {
    await this.request('POST', `/feed-items/${id}/read`, { body: {} });
  }

  // ---- the transport ----

  /** One API call, with the retry rules. For routes this SDK does not wrap. */
  async request<T = unknown>(method: string, route: string, o: CallOptions = {}): Promise<T> {
    const write = method !== 'GET';
    const key = write ? (o.idempotencyKey ?? crypto.randomUUID()) : undefined;
    const url = this.url + (route.startsWith('/.') ? '' : '/v1') + route + queryString(o.query);
    const body = o.body === undefined ? undefined : JSON.stringify(stripUndefined(o.body));
    const timeout = this.timeoutMs + (o.wait ?? 0) * 1000;
    for (let tries = 1; ; tries++) {
      const headers: Record<string, string> = { accept: 'application/json' };
      const token = o.token ?? (typeof this.token === 'function' ? await this.token() : this.token);
      if (token) headers.authorization = `Bearer ${token}`;
      if (key) headers['idempotency-key'] = key;
      if (body !== undefined) headers['content-type'] = 'application/json';
      const signal = o.signal ? AbortSignal.any([o.signal, AbortSignal.timeout(timeout)]) : AbortSignal.timeout(timeout);
      let res: Response;
      try {
        res = await this.fetchFn(url, { method, headers, ...(body !== undefined ? { body } : {}), signal, redirect: 'error', cache: 'no-store' });
      } catch (e) {
        if (o.signal?.aborted) throw new StafetError({ status: 0, code: 'aborted', message: 'the call was aborted', cause: e });
        const t = tlsError(e);
        if (t) throw t; // the same handshake would fail again
        // Every call here is a read or a write with its key, so all may repeat.
        if (tries < this.retry.attempts) {
          await sleep(delay(this.retry, tries), o.signal);
          continue;
        }
        throw transport(e);
      }
      const text = await res.text().catch(() => '');
      if (res.ok) return (text ? parse(text, res.status) : null) as T;
      const retryAfter = retryAfterSeconds(res.headers.get('retry-after'));
      const err = apiError(res.status, text, retryAfter);
      if (retryableStatus(res.status) && tries < this.retry.attempts) {
        const wait = retryAfter !== undefined ? retryAfter * 1000 : delay(this.retry, tries);
        if (wait <= this.retry.maxRetryAfterMs) {
          await sleep(wait, o.signal);
          continue;
        }
      }
      throw err;
    }
  }
}

// ---- helpers ----

function parseBase(url: string, insecure: boolean): string {
  let u: URL;
  try {
    u = new URL(url);
  } catch {
    throw config(`server URL ${JSON.stringify(url)} is not a URL`);
  }
  if (u.protocol === 'http:') {
    const host = u.hostname.replace(/^\[|\]$/g, '');
    const loopback = host === 'localhost' || /^127\./.test(host) || host === '::1';
    if (!loopback && !insecure) throw config(`${url} is plain http to a host that is not loopback; use https`);
  } else if (u.protocol !== 'https:') {
    throw config(`server URL scheme ${u.protocol} is not supported; use https`);
  }
  if (u.search || u.hash || u.username) throw config('a server URL has no query, fragment or user');
  return u.origin + u.pathname.replace(/\/+$/, '');
}

function config(message: string): StafetError {
  return new StafetError({ status: 0, code: 'config', message });
}

export function principal(p: string): string {
  return p.includes(':') ? p : `agent:${p}`;
}

/** Encodes one path segment. */
export function seg(s: string): string {
  return encodeURIComponent(s);
}

/** Encodes a path of segments (a channel, an agent name), keeping the slashes. */
export function path(s: string): string {
  return s.split('/').map(seg).join('/');
}

function pick(o: Write): Write {
  return { ...(o.idempotencyKey ? { idempotencyKey: o.idempotencyKey } : {}), ...(o.signal ? { signal: o.signal } : {}) };
}

function queryString(q: Record<string, unknown> | undefined): string {
  if (!q) return '';
  const p = new URLSearchParams();
  for (const [k, v] of Object.entries(q)) if (v !== undefined && v !== null && v !== '') p.set(k, String(v));
  const s = p.toString();
  return s ? `?${s}` : '';
}

function stripUndefined(v: unknown): unknown {
  return JSON.parse(JSON.stringify(v));
}

function parse(text: string, status: number): unknown {
  try {
    return JSON.parse(text);
  } catch {
    throw new StafetError({ status, code: 'decode', message: `unexpected answer (${status}): not JSON` });
  }
}

function retryAfterSeconds(h: string | null): number | undefined {
  const n = h === null ? NaN : Number.parseInt(h.trim(), 10);
  return Number.isFinite(n) && n >= 0 ? n : undefined;
}

const BY_STATUS: Record<number, string> = { 400: 'invalid', 401: 'unauthenticated', 403: 'forbidden', 404: 'not_found', 409: 'conflict', 413: 'too_large', 429: 'busy', 503: 'unavailable' };

function apiError(status: number, text: string, retryAfter?: number): StafetError {
  try {
    const e = (JSON.parse(text) as { error?: { code?: string; message?: string; hint?: string; data?: unknown } }).error;
    if (e && typeof e.message === 'string') {
      return new StafetError({ status, code: e.code ?? 'unknown', message: e.message, ...(e.hint ? { hint: e.hint } : {}), ...(e.data !== undefined ? { data: e.data } : {}), ...(retryAfter !== undefined ? { retryAfter } : {}) });
    }
  } catch {
    // Not the protocol's: a proxy's page, say.
  }
  return new StafetError({ status, code: BY_STATUS[status] ?? 'unknown', message: `${status}: ${text.trim().slice(0, 200)}`, ...(retryAfter !== undefined ? { retryAfter } : {}) });
}

const TLS_HINT = 'If the certificate is right, this runtime may not offer X25519MLKEM768, which a Stafet server requires. See docs/17_sdks.md.';

/** A failed TLS handshake or certificate check: not transient, and not worth repeating. */
function tlsError(e: unknown): StafetError | undefined {
  const c = (e as { cause?: { code?: string; reason?: string; message?: string } }).cause;
  const code = c?.code ?? '';
  if (code.startsWith('ERR_SSL_')) {
    return new StafetError({ status: 0, code: 'tls', message: `TLS handshake failed: ${c?.reason ?? code}`, hint: TLS_HINT, cause: e });
  }
  if (/^(CERT_|DEPTH_ZERO|UNABLE_TO_|SELF_SIGNED|ERR_TLS_CERT)/.test(code)) {
    return new StafetError({ status: 0, code: 'tls_certificate', message: `the server's certificate was not accepted: ${code}`, cause: e });
  }
  return undefined;
}

/** Text that never carries a URL or a header, so no token leaks into a message. */
function transport(e: unknown): StafetError {
  const c = (e as { cause?: { code?: string; message?: string } }).cause;
  const name = (e as Error).name;
  const what = name === 'TimeoutError' ? 'timed out' : 'could not reach the server';
  const why = c?.code ?? c?.message;
  return new StafetError({ status: 0, code: 'unreachable', message: why ? `${what}: ${why}` : what, cause: e });
}

export { ClaimLost };
