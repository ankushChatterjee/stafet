// The page and its data, on this machine only.
//
// It shows everything the observer's token may read, so it trusts nothing
// but its own page: it binds loopback, refuses a Host that is not its own
// (DNS rebinding), and asks for a key on every request for data. The board's
// token never leaves this process.

import { createServer } from 'node:http';
import { readFileSync } from 'node:fs';
import { createHash, timingSafeEqual } from 'node:crypto';
import { Refused } from './board.js';

const FILES = { '/': ['index.html', 'text/html'], '/app.js': ['app.js', 'text/javascript'], '/charts.js': ['charts.js', 'text/javascript'], '/app.css': ['app.css', 'text/css'] };
const HEADERS = {
  'content-security-policy': "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
  'x-content-type-options': 'nosniff',
  'referrer-policy': 'no-referrer',
  'cache-control': 'no-store',
};
const SLOW = 8 << 20; // bytes a browser may leave unread before it is dropped

const digest = (s) => createHash('sha256').update(s).digest();

export function serve({ collector, board, key, port }) {
  const want = digest(`Bearer ${key}`);
  const page = new Map(Object.entries(FILES).map(([path, [file, type]]) => [path, { body: readFileSync(new URL(`../page/${file}`, import.meta.url)), type }]));

  const server = createServer(async (req, res) => {
    const json = (status, body) => {
      res.writeHead(status, { ...HEADERS, 'content-type': 'application/json' });
      res.end(JSON.stringify(body));
    };
    try {
      const own = server.address().port;
      if (![`127.0.0.1:${own}`, `localhost:${own}`].includes(req.headers.host)) return json(421, { error: 'not this host' });
      if (req.method !== 'GET') return json(405, { error: 'reads only' });
      const { pathname, searchParams } = new URL(req.url, 'http://x');
      const file = page.get(pathname);
      if (file) {
        res.writeHead(200, { ...HEADERS, 'content-type': `${file.type}; charset=utf-8` });
        return res.end(file.body);
      }
      if (!timingSafeEqual(digest(req.headers.authorization ?? ''), want)) return json(401, { error: 'open the link `up` printed' });

      if (pathname === '/api/stream') return stream(collector, board, req, res);
      if (pathname === '/api/trends') {
        const hours = { 1: 1, 6: 6, 24: 24 }[searchParams.get('hours')] ?? 1;
        return json(200, { ...collector.model.trends(Date.now(), hours), models: collector.model.models(Date.now(), hours) });
      }
      if (pathname === '/metrics') {
        res.writeHead(200, { ...HEADERS, 'content-type': 'text/plain; version=0.0.4; charset=utf-8' });
        return res.end(collector.model.prometheus(collector.health, collector.agents));
      }
      const thread = /^\/api\/threads\/(msg_[0-9a-f]{1,64})$/.exec(pathname);
      if (thread) {
        const after = Number(searchParams.get('after')) || 0;
        const got = await board.get(`/threads/${thread[1]}?after_seq=${after}`);
        return json(200, { ...got, history: collector.model.tasks.get(thread[1])?.history ?? [] });
      }
      return json(404, { error: 'no such page' });
    } catch (e) {
      if (res.headersSent) return res.destroy();
      json(e instanceof Refused ? e.status : 502, { error: e instanceof Refused ? e.message : 'the Stafet server does not answer' });
    }
  });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(port, '127.0.0.1', () => resolve(server));
  });
}

/** Everything now, then each change, as server-sent events. */
function stream(collector, board, req, res) {
  res.writeHead(200, { ...HEADERS, 'content-type': 'text/event-stream' });
  const send = (type, data) => {
    if (res.writableLength > SLOW) return res.destroy(); // it reconnects, and starts afresh
    res.write(`event: ${type}\ndata: ${JSON.stringify(data)}\n\n`);
  };
  const all = () => send('all', { ...collector.snapshot(), url: board.url });
  const summary = () => send('summary', collector.model.summary(Date.now()));
  const on = { reset: all };
  for (const type of ['event', 'message', 'task', 'agents', 'health']) on[type] = (data) => send(type, data);
  for (const [type, f] of Object.entries(on)) collector.on(type, f);
  all();
  summary();
  const tick = setInterval(summary, 1000);
  req.on('close', () => {
    clearInterval(tick);
    for (const [type, f] of Object.entries(on)) collector.off(type, f);
  });
}
