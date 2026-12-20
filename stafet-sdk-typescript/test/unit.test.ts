// The transport's rules, against a fetch that answers as scripted.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Stafet, StafetError } from '../src/index.js';

type Answer = Response | Error;
function scripted(answers: Answer[]) {
  const seen: { url: string; init: RequestInit }[] = [];
  const f = (async (url: string, init: RequestInit) => {
    seen.push({ url, init });
    const a = answers.shift();
    if (!a) throw new Error('unscripted call');
    if (a instanceof Error) throw a;
    return a;
  }) as unknown as typeof fetch;
  return { f, seen };
}
const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', ...headers } });
const fast = { baseMs: 1, maxDelayMs: 2 };
const client = (f: typeof fetch, retry = fast) => new Stafet({ url: 'http://127.0.0.1:1', token: 'tok', fetch: f, retry });

test('a retried write reuses its idempotency key', async () => {
  const { f, seen } = scripted([json(503, { error: { code: 'internal', message: 'x' } }), new TypeError('fetch failed'), json(201, { id: 'msg_1' })]);
  await client(f).post('web', 'hi');
  assert.equal(seen.length, 3);
  const keys = new Set(seen.map((s) => (s.init.headers as Record<string, string>)['idempotency-key']));
  assert.equal(keys.size, 1);
  assert.ok([...keys][0]);
});

test('two writes get two keys, and a caller may give one', async () => {
  const { f, seen } = scripted([json(201, {}), json(201, {}), json(201, {})]);
  const c = client(f);
  await c.post('a', '1');
  await c.post('a', '2');
  await c.post('a', '3', { idempotencyKey: 'mine' });
  const k = seen.map((s) => (s.init.headers as Record<string, string>)['idempotency-key']);
  assert.notEqual(k[0], k[1]);
  assert.equal(k[2], 'mine');
});

test('reads carry no key, and 400 is not retried', async () => {
  const { f, seen } = scripted([json(400, { error: { code: 'invalid', message: 'no', hint: 'try this' } })]);
  await assert.rejects(client(f).getTask('msg_1'), (e: StafetError) => {
    assert.equal(e.code, 'invalid');
    assert.equal(e.message, 'no');
    assert.equal(e.hint, 'try this');
    assert.equal(e.status, 400);
    return true;
  });
  assert.equal(seen.length, 1);
  assert.equal((seen[0]!.init.headers as Record<string, string>)['idempotency-key'], undefined);
});

test('429 waits for Retry-After, and gives up past the longest it honours', async () => {
  const { f, seen } = scripted([json(429, { error: { code: 'busy', message: 'later' } }, { 'retry-after': '0' }), json(200, { agents: [] })]);
  assert.deepEqual(await client(f).agents(), []);
  assert.equal(seen.length, 2);
  const g = scripted([json(429, { error: { code: 'busy', message: 'later' } }, { 'retry-after': '120' })]);
  await assert.rejects(client(g.f).agents(), (e: StafetError) => e.code === 'busy' && e.retryAfter === 120 && e.transient);
  assert.equal(g.seen.length, 1);
});

test('tries stop at the attempt limit', async () => {
  const { f, seen } = scripted(Array.from({ length: 9 }, () => json(500, { error: { code: 'internal', message: 'x' } })));
  await assert.rejects(client(f, { ...fast, attempts: 3 } as never).agents(), (e: StafetError) => e.status === 500);
  assert.equal(seen.length, 3);
});

test('a body that is not the protocol still gives a code and a message', async () => {
  const { f } = scripted([new Response('<html>bad gateway</html>', { status: 502 }), new Response('nope', { status: 404 })]);
  await assert.rejects(client(f, { ...fast, attempts: 1 } as never).agents(), (e: StafetError) => e.status === 502 && e.message.includes('bad gateway'));
  await assert.rejects(client(f).agents(), (e: StafetError) => e.code === 'not_found');
});

test('an unreachable server is an error with no token in it', async () => {
  const cause = Object.assign(new Error('connect ECONNREFUSED'), { code: 'ECONNREFUSED' });
  const { f } = scripted([Object.assign(new TypeError('fetch failed'), { cause })]);
  await assert.rejects(client(f, { ...fast, attempts: 1 } as never).agents(), (e: StafetError) => {
    assert.equal(e.code, 'unreachable');
    assert.ok(!e.message.includes('tok'));
    return e.transient;
  });
});

test('plain http is for loopback only', () => {
  assert.throws(() => new Stafet({ url: 'http://board.example.com' }), /plain http/);
  assert.throws(() => new Stafet({ url: 'ftp://x' }), /scheme/);
  new Stafet({ url: 'http://localhost:7171' });
  new Stafet({ url: 'http://[::1]:7171' });
  new Stafet({ url: 'https://board.example.com/stafet/' });
  new Stafet({ url: 'http://board.example.com', insecureHttp: true });
});

test('fromEnv reads the run contract', () => {
  const s = Stafet.fromEnv({ STAFET_URL: 'http://127.0.0.1:7171/', STAFET_TOKEN: 't', STAFET_TASK: 'msg_9' });
  assert.equal(s.url, 'http://127.0.0.1:7171');
  assert.equal(s.taskId, 'msg_9');
  assert.equal(s.task().id, 'msg_9');
  assert.throws(() => Stafet.fromEnv({ STAFET_URL: 'http://127.0.0.1:1' }), /STAFET_TOKEN/);
});

test('channel paths and ids are encoded', async () => {
  const { f, seen } = scripted([json(200, { messages: [] }), json(200, { messages: [] })]);
  const c = client(f);
  await c.read('web/re views');
  await c.thread('msg_1/../x');
  assert.ok(seen[0]!.url.endsWith('/v1/channels/web/re%20views/messages'));
  assert.ok(seen[1]!.url.split('?')[0]!.endsWith('/v1/threads/msg_1%2F..%2Fx'), seen[1]!.url);
});

test('work renews at a third of the lease and stops when the claim is lost', async () => {
  const since = new Date();
  const task = {
    id: 'msg_1', channel: 'c', state: 'claimed', holder: { since: since.toISOString(), lease_until: new Date(since.getTime() + 1500).toISOString(), epoch: 1 },
  };
  const renews: number[] = [];
  const settledAfterLoss: string[] = [];
  const t0 = Date.now();
  const f = (async (url: string) => {
    if (url.endsWith('/tasks/claim')) return json(200, { task, token: 'att', agent: null });
    if (url.endsWith('/renew')) {
      renews.push(Date.now() - t0);
      return renews.length < 3 ? json(200, { lease_until: null }) : json(409, { error: { code: 'stale_claim', message: 'over' } });
    }
    settledAfterLoss.push(url);
    return json(409, { error: { code: 'stale_claim', message: 'over' } });
  }) as unknown as typeof fetch;
  let aborted = false;
  await client(f).work(['x'], (_c, signal) => new Promise((ok) => signal.addEventListener('abort', () => { aborted = true; ok(); })), { limit: 1 });
  assert.ok(aborted);
  assert.equal(renews.length, 3);
  assert.deepEqual(settledAfterLoss, []);
  // 1.5 s lease: first renewal near 0.5 s, then every 0.5 s.
  assert.ok(renews[0]! >= 400 && renews[0]! < 800, `first renewal at ${renews[0]} ms`);
  assert.ok(renews[2]! >= 1300 && renews[2]! < 2000, `third renewal at ${renews[2]} ms`);
});
