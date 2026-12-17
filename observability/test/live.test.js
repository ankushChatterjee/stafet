// The collector and the page's server against a scripted Stafet server
// over real HTTP: a stream that breaks, and callers who should get nothing.

import assert from 'node:assert/strict';
import { createServer, request } from 'node:http';
import { after, test } from 'node:test';
import { Board } from '../src/board.js';
import { Collector } from '../src/collector.js';
import { serve } from '../src/server.js';

const TOKEN = 'board-token-canary';
const log = [];
const streams = new Set();
const cursors = [];
const methods = new Set();
const send = (res, e) => res.write(`id: ${e.cursor}\ndata: ${JSON.stringify(e)}\n\n`);

const fake = createServer((req, res) => {
  methods.add(req.method);
  const url = new URL(req.url, 'http://x');
  const json = (status, b) => { res.writeHead(status, { 'content-type': 'application/json' }); res.end(JSON.stringify(b)); };
  if (url.pathname === '/readyz') return res.end('ok');
  if (req.headers.authorization !== `Bearer ${TOKEN}`) return json(401, { error: { message: 'no' } });
  if (url.pathname === '/v1/events/stream') {
    const from = url.searchParams.get('cursor');
    cursors.push(from);
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    for (const e of log.slice(log.findIndex((e) => e.cursor === from) + 1)) send(res, e);
    res.write(': hello\n\n');
    streams.add(res);
    return res.on('close', () => streams.delete(res));
  }
  if (url.pathname === '/v1/agents') return json(200, { agents: [] });
  const m = /^\/v1\/messages\/(.+)$/.exec(url.pathname);
  if (m) return json(200, { id: m[1], thread: m[1], channel: 'web', author: 'user:a', text: `words of ${m[1]}`, data: null, task: null });
  json(404, { error: { message: 'nothing here' } });
});
await new Promise((r) => fake.listen(0, '127.0.0.1', r));

const post = (i, ago = 0) => {
  const e = { cursor: `1-${i}`, id: `evt_${i}`, channel: 'web', kind: 'message.posted', subject: `msg_${i}`, actor: 'user:a', via: null, at: new Date(Date.now() - ago).toISOString(), data: { thread: `msg_${i}` } };
  log.push(e);
  for (const s of streams) send(s, e);
};
const until = async (what) => {
  for (let i = 0; i < 400; i++) { if (what()) return; await new Promise((r) => setTimeout(r, 25)); }
  assert.fail(`never: ${what}`);
};

post(1, 60_000);
post(2, 50_000);
const board = new Board(`http://127.0.0.1:${fake.address().port}`, TOKEN);
const collector = new Collector(board);
const server = await serve({ collector, board, key: 'page-key', port: 0 });
const port = server.address().port;
collector.start();
after(() => {
  collector.stop();
  server.closeAllConnections(); server.close();
  fake.closeAllConnections(); fake.close();
});

const get = (path, headers = {}, method = 'GET') => new Promise((resolve, reject) => {
  const r = request({ port, host: '127.0.0.1', path, method, headers: { host: `127.0.0.1:${port}`, ...headers } }, (res) => {
    let body = '';
    // An open stream has no end: what matters is that it was opened.
    if (res.headers['content-type'] === 'text/event-stream') { r.destroy(); return resolve({ status: res.statusCode, body, headers: res.headers }); }
    res.on('data', (d) => (body += d));
    res.on('end', () => resolve({ status: res.statusCode, body, headers: res.headers }));
  });
  r.on('error', reject);
  r.end();
});
const KEY = { authorization: 'Bearer page-key' };

test('what was posted before it started is there, with its text', async () => {
  await until(() => collector.model.messages.size === 2);
  assert.equal(collector.snapshot().messages[0].text, 'words of msg_1');
});

test('a broken stream resumes: nothing is lost and nothing counts twice', async () => {
  await until(() => streams.size === 1);
  post(3);
  await until(() => collector.model.kinds.get('message.posted') === 3);
  for (const s of streams) s.destroy();
  await until(() => streams.size === 0);
  assert.equal(collector.health.following, false);
  post(4); // while it is away
  await until(() => streams.size === 1);
  post(5);
  await until(() => collector.model.kinds.get('message.posted') === 5);
  assert.deepEqual(cursors, ['0', '1-3']);
  assert.deepEqual(collector.model.events.map((e) => e.subject), ['msg_1', 'msg_2', 'msg_3', 'msg_4', 'msg_5']);
  assert.equal(collector.health.following, true);
});

test('data needs the key, this host and a GET', async () => {
  for (const path of ['/api/stream', '/api/trends', '/api/threads/msg_1', '/metrics', '/nothing']) {
    assert.equal((await get(path)).status, 401, path);
    assert.equal((await get(path, { authorization: 'Bearer wrong' })).status, 401, path);
    assert.equal((await get(path, { ...KEY, host: 'evil.example' })).status, 421, path);
    assert.equal((await get(path, KEY, 'POST')).status, 405, path);
  }
  assert.equal((await get('/', { host: 'evil.example' })).status, 421);
  assert.equal((await get('/metrics', KEY)).status, 200);
});

test('only a thread is fetched for the page, and nothing is ever written', async () => {
  const before = methods.size;
  assert.equal((await get('/api/threads/..%2fsecrets', KEY)).status, 404);
  assert.equal((await get('/api/threads/msg_../../secrets', KEY)).status, 404);
  assert.equal((await get('/api/threads/msg_1', KEY)).status, 404);
  assert.equal(before, 1);
  assert.deepEqual([...methods], ['GET']);
});

test("the board's token is in no answer, and no page runs a script of anyone else's", async () => {
  for (const path of ['/', '/app.js', '/charts.js', '/metrics', '/api/trends']) {
    const r = await get(path, KEY);
    assert.equal(r.status, 200, path);
    assert.ok(!r.body.includes(TOKEN) && !r.body.includes('page-key'), path);
    assert.match(r.headers['content-security-policy'], /default-src 'none'; script-src 'self'/);
  }
  assert.ok(!JSON.stringify(collector.snapshot()).includes(TOKEN));
});
