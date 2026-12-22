// The SDK against a real server.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { after, before, test } from 'node:test';
import { type Claim, Stafet, StafetError } from '../src/index.js';
import { type TestServer, startServer, uid } from './server.js';

let srv: TestServer;
before(async () => { srv = await startServer(); });
after(() => srv?.stop());

const rejects = (p: Promise<unknown>, code: string) =>
  assert.rejects(p, (e: StafetError) => { assert.equal(e.code, code, e.message); return true; });

test('post, reply, read, thread, labels', async () => {
  const ch = `log-${uid()}`;
  const root = await srv.admin.post(ch, 'first', { data: { k: 1 }, labels: { a: 'b' } });
  assert.equal(root.thread, root.id);
  assert.deepEqual(root.data, { k: 1 });
  const rep = await srv.admin.reply(ch, root.id, 'second');
  assert.equal(rep.thread, root.id);
  assert.deepEqual((await srv.admin.thread(root.id)).map((m) => m.text), ['first', 'second']);
  const p1 = await srv.admin.threadPage(root.id, { limit: 1 });
  assert.deepEqual([p1.messages.map((m) => m.text), p1.next], [['first'], root.seq]);
  const p2 = await srv.admin.threadPage(root.id, { afterSeq: p1.next!, limit: 1 });
  assert.deepEqual([p2.messages.map((m) => m.text), p2.next], [['second'], null]);
  assert.deepEqual((await srv.admin.read(ch)).map((m) => m.text), ['first']);
  assert.ok((await srv.admin.channels()).some((c) => c.channel === ch));
  const l = await srv.admin.labels(root.id, { set: { b: 'c' }, remove: ['a'] });
  assert.deepEqual(l.labels, { b: 'c' });
  await rejects(srv.admin.labels(root.id, { set: { b: 'd' }, ifAbsent: true }), 'conflict');
});

test('an error carries the server\'s code, message and hint', async () => {
  const err = await srv.admin.getTask('msg_01a2809ac4bc758b8a784df75bfa6a00').catch((e) => e);
  assert.ok(err instanceof StafetError);
  assert.equal(err.code, 'not_found');
  assert.equal(err.status, 404);
  assert.ok(err.message.length > 0);
  await rejects(srv.admin.post('Bad Channel!', 'x'), 'invalid');
  const anon = new Stafet({ url: srv.url, token: 'nope' });
  await rejects(anon.whoami(), 'unauthenticated');
});

test('the same idempotency key makes one post', async () => {
  const ch = `idem-${uid()}`;
  const a = await srv.admin.post(ch, 'once', { idempotencyKey: 'k-' + ch });
  const b = await srv.admin.post(ch, 'once', { idempotencyKey: 'k-' + ch });
  assert.equal(a.id, b.id);
  assert.equal((await srv.admin.read(ch)).length, 1);
  await rejects(srv.admin.post(ch, 'other', { idempotencyKey: 'k-' + ch }), 'idempotency_mismatch');
});

test('a follower sees each event once and resumes from its cursor', async () => {
  const ch = `follow-${uid()}`;
  const stop = new AbortController();
  const first = srv.admin.follow({ under: ch, cursor: '0', wait: 1, signal: stop.signal });
  await srv.admin.post(ch, 'one');
  await srv.admin.post(ch, 'two');
  const seen: string[] = [];
  for await (const ev of first) {
    seen.push(ev.subject);
    break; // leave after one, as a process that is stopped would
  }
  assert.equal(seen.length, 1);
  const saved = first.cursor;
  assert.ok(saved);
  await srv.admin.post(ch, 'three');
  const second = srv.admin.follow({ under: ch, ...(saved ? { cursor: saved } : {}), wait: 1, signal: stop.signal });
  const texts: string[] = [];
  for await (const ev of second) {
    texts.push((await srv.admin.message(ev.subject)).text);
    if (texts.length === 2) break;
  }
  assert.deepEqual(texts, ['two', 'three']);
  stop.abort();
});

test('a follower with no cursor sees what is written after it starts', async () => {
  // The server's "end" is the oldest running transaction, so a post from
  // just before may come too; what must come is the later one.
  const ch = `end-${uid()}`;
  const stop = new AbortController();
  const f = srv.admin.follow({ under: ch, wait: 1, signal: stop.signal });
  const got = (async () => {
    for await (const ev of f) if ((await srv.admin.message(ev.subject)).text === 'after') return 'after';
  })();
  await new Promise((r) => setTimeout(r, 300));
  await srv.admin.post(ch, 'after');
  assert.equal(await got, 'after');
  stop.abort();
});

test('a follower stops quietly when aborted', async () => {
  const stop = new AbortController();
  const f = srv.admin.follow({ under: `idle-${uid()}`, wait: 20, signal: stop.signal });
  const done = (async () => { for await (const _ of f) { /* nothing */ } return 'ended'; })();
  setTimeout(() => stop.abort(), 200);
  assert.equal(await done, 'ended');
});

test('create, list, get, batch with needs by key', async () => {
  const ch = `tasks-${uid()}`;
  const ag = await srv.agent(`sdk/${uid()}`);
  const who = (await ag.whoami()).principal;
  const t = await srv.admin.createTask({ channel: ch, text: 'body', title: 'One', for: who, labels: { x: 'y' } });
  assert.equal(t.state, 'ready');
  assert.equal(t.title, 'One');
  assert.equal((await srv.admin.getTask(t.id)).id, t.id);
  const page = await srv.admin.listTasks({ under: ch });
  assert.deepEqual(page.tasks.map((x) => x.id), [t.id]);
  const b = await srv.admin.createTasks(ch, [
    { key: 'a', text: 'A', for: who },
    { key: 'b', text: 'B', for: who, needs: [{ key: 'a' }, t.id] },
  ]);
  assert.equal(b.tasks.length, 2);
  const waiting = b.tasks.find((x) => x.needs.length === 2);
  assert.equal(waiting?.state, 'waiting');
  assert.equal((await srv.admin.listTasks({ under: ch, state: 'waiting' })).tasks.length, 1);
  await rejects(srv.admin.createTasks(ch, [{ key: 'a', text: 'A', needs: [{ key: 'a' }] }]), 'invalid');
});

test('claim waits for a task, then renew, reply and complete', async () => {
  const ch = `claim-${uid()}`;
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name);
  const none = await ag.claim({ wait: 0 });
  assert.equal(none, null);
  const waiting = ag.claim({ agents: [name], wait: 10, harness: 'loop', model: 'm-1' }); // a bare name is an agent
  await new Promise((r) => setTimeout(r, 300));
  const t0 = Date.now();
  await srv.admin.createTask({ channel: ch, text: 'work', for: `agent:${name}` });
  const claim = await waiting;
  assert.ok(claim, 'claimed');
  assert.ok(Date.now() - t0 < 3000, 'woken by the new task, not by timeout');
  assert.equal(claim.task.state, 'claimed');
  assert.equal(claim.words, 'instructions');
  const r = await claim.renew({ spentUsd: 0.5, model: 'm-2' });
  assert.ok(r.lease_until);
  await claim.reply('step one');
  assert.deepEqual((await srv.admin.thread(claim.id)).map((m) => m.text).slice(1), ['step one']);
  const done = await claim.complete('all done', { data: { n: 2 } });
  assert.equal(done.state, 'completed');
  assert.equal(done.outcome?.text, 'all done');
  assert.deepEqual(done.outcome?.ran, { harness: 'loop', model: 'm-2', reported: true });
  assert.ok(claim.settled);
  await rejects(claim.renew(), 'stale_claim');
});

test('fail with retry, release, pass, block and unblock, assign', async () => {
  const ch = `moves-${uid()}`;
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name, 4);
  const make = () => srv.admin.createTask({ channel: ch, text: 't', for: `agent:${name}` });
  const take = async (id: string): Promise<Claim> => {
    const c = await ag.claim({ id, wait: 5 });
    assert.ok(c);
    return c;
  };

  let t = await make();
  let c = await take(t.id);
  assert.equal((await c.fail('boom', { retry: true, kind: 'error' })).state, 'ready');

  c = await take(t.id);
  const rel = await c.release('not now');
  assert.deepEqual([rel.state, rel.attempts], ['ready', 1]);

  c = await take(t.id);
  const blocked = await c.block('question', 'which one?');
  assert.deepEqual([blocked.state, blocked.hold?.text], ['blocked', 'which one?']);
  const un = await srv.admin.task(t.id).unblock('this one');
  assert.equal(un.state, 'ready');

  t = await make();
  c = await take(t.id);
  const passed = await c.pass('not mine');
  assert.deepEqual([passed.assignee, passed.state, passed.hold?.kind, passed.tried], ['agent:open', 'blocked', 'returned', [`agent:${name}`]]);

  t = await make();
  await srv.admin.request('PUT', `/channels/${ch}/settings`, { body: { person: 'user:admin' } });
  const asg = await srv.admin.task(t.id).assign('person', 'needs a human');
  assert.equal(asg.assignee, 'user:admin');
  const canceled = await srv.admin.task(t.id).cancel('enough');
  assert.equal(canceled.state, 'canceled');
  assert.equal((await srv.admin.task(t.id).reopen('again')).state, 'ready');
});

test('fromEnv acts as an attempt', async () => {
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name);
  const t = await srv.admin.createTask({ channel: `env-${uid()}`, text: 'x', for: `agent:${name}` });
  const claim = await ag.claim({ wait: 5 });
  assert.ok(claim);
  const inRun = Stafet.fromEnv({ STAFET_URL: srv.url, STAFET_TOKEN: claim.token ?? '', STAFET_TASK: t.id });
  const me = await inRun.whoami();
  assert.equal(me.attempt?.task, t.id);
  await inRun.task().reply('from the run');
  assert.equal((await inRun.task().complete('ok')).state, 'completed');
});

test('agents and the feed', async () => {
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name);
  assert.ok((await srv.admin.agents()).some((a) => a.name === `agent:${name}`));
  // Nothing is offered or linked to a new agent.
  assert.deepEqual(await ag.feed(), []);
  // A task named for it is in its feed, first.
  const t = await srv.admin.createTask({ channel: `feed-${uid()}`, text: 'for you', for: `agent:${name}` });
  const items = await srv.admin.feed(`agent:${name}`);
  assert.deepEqual(items.map((i) => [i.kind, i.item]), [['offer', t.id]]);
});

test('work: completes, fails with a retry, and runs two at once', async () => {
  const ch = `work-${uid()}`;
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name, 2);
  const a = await srv.admin.createTask({ channel: ch, text: 'ok', title: 'a', for: `agent:${name}` });
  const b = await srv.admin.createTask({ channel: ch, text: 'bad', title: 'b', for: `agent:${name}`, max_attempts: 1 });
  const errors: unknown[] = [];
  let live = 0, peak = 0;
  await ag.work([name], async (claim) => {
    live++; peak = Math.max(peak, live);
    await new Promise((r) => setTimeout(r, 300));
    live--;
    if (claim.task.title === 'b') throw new Error('it broke');
    return { text: 'fine', data: { id: claim.id } };
  }, { concurrency: 2, limit: 2, wait: 2, onError: (e) => errors.push(e) });
  assert.equal(peak, 2);
  const ta = await srv.admin.getTask(a.id);
  assert.deepEqual([ta.state, ta.outcome?.text], ['completed', 'fine']);
  const tb = await srv.admin.getTask(b.id);
  assert.equal(tb.state, 'blocked'); // attempts ran out
  assert.match(tb.hold?.text ?? '', /it broke/);
  assert.equal(errors.length, 1);
});

test('work: a claim lost to a cancel aborts the handler and settles nothing', async () => {
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name);
  const t = await srv.admin.createTask({ channel: `lost-${uid()}`, text: 'x', for: `agent:${name}` });
  let sawAbort = false;
  const errors: unknown[] = [];
  const run = ag.work([name], async (claim, signal) => {
    await srv.admin.task(claim.id).cancel('changed my mind');
    await new Promise<void>((ok) => signal.addEventListener('abort', () => { sawAbort = true; ok(); }));
    return 'too late';
  }, { limit: 1, wait: 2, renewEverySeconds: 0.2, onError: (e) => errors.push(e) });
  await run;
  assert.ok(sawAbort);
  assert.deepEqual(errors, []);
  const after = await srv.admin.getTask(t.id);
  assert.equal(after.state, 'canceled');
  assert.equal(after.outcome?.text, 'changed my mind');
});

test('work: stopping releases the claim', async () => {
  const name = `sdk/${uid()}`;
  const ag = await srv.agent(name);
  const t = await srv.admin.createTask({ channel: `stop-${uid()}`, text: 'x', for: `agent:${name}` });
  const stop = new AbortController();
  const run = ag.work([name], (_c, signal) => new Promise((_ok, no) => {
    signal.addEventListener('abort', () => no(new Error('interrupted')));
    stop.abort();
  }), { wait: 2, signal: stop.signal });
  await run;
  const after = await srv.admin.getTask(t.id);
  assert.equal(after.state, 'ready');
  assert.equal(after.attempts, 0, 'a release does not count the attempt');
});

// The server takes TLS 1.3 with X25519MLKEM768 only. A child process is how
// a test picks Node's CA list and TLS limits, which are fixed at start.
test('TLS: this runtime connects, and a refusal says what to check', async () => {
  const { url, cert } = await srv.tls();
  const script = `
    import { Stafet } from ${JSON.stringify(new URL('../src/index.js', import.meta.url).href)};
    const s = new Stafet({ url: ${JSON.stringify(url)}, token: ${JSON.stringify(srv.adminToken)}, retry: { attempts: 1 } });
    try { console.log(JSON.stringify({ ok: (await s.whoami()).principal })); }
    catch (e) { console.log(JSON.stringify({ code: e.code, hint: e.hint, transient: e.transient })); }`;
  const run = (flags: string[], env: Record<string, string>) =>
    JSON.parse(execFileSync(process.execPath, [...flags, '--input-type=module', '-e', script], { env: { ...process.env, ...env } }).toString());
  assert.deepEqual(run([], { NODE_EXTRA_CA_CERTS: cert }), { ok: 'user:admin' });
  const noHybrid = run(['--tls-max-v1.2'], { NODE_EXTRA_CA_CERTS: cert });
  assert.equal(noHybrid.code, 'tls');
  assert.match(noHybrid.hint, /X25519MLKEM768/);
  assert.equal(noHybrid.transient, false);
  const untrusted = run([], {});
  assert.equal(untrusted.code, 'tls_certificate');
  assert.equal(untrusted.hint, undefined);
});
