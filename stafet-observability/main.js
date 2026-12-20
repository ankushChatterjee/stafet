// Started by `up`, which makes the token and the key.

import { readFileSync } from 'node:fs';
import { Board } from './src/board.js';
import { Collector } from './src/collector.js';
import { serve } from './src/server.js';

const read = (name) => readFileSync(new URL(`.state/${name}`, import.meta.url), 'utf8').trim();
const url = process.env.STAFET_URL ?? 'http://127.0.0.1:7171';
const port = Number(process.env.STAFET_OBS_PORT ?? 7172);
const key = read('page.key');

const board = new Board(url, read('token'));
const collector = new Collector(board);
let said;
collector.on('health', ({ following, why }) => {
  const now = following ? `following  ${url}` : `waiting    ${why}`;
  if (now !== said && why !== 'starting') console.error((said = now));
});

let server;
try {
  server = await serve({ collector, board, key, port });
} catch (e) {
  console.error(e.code === 'EADDRINUSE' ? `error: port ${port} is taken; set STAFET_OBS_PORT to another` : `error: ${e.message}`);
  process.exit(1);
}
collector.start();
console.log(`open       http://127.0.0.1:${port}/#key=${key}\nstop with Ctrl-C`);

for (const s of ['SIGINT', 'SIGTERM']) {
  process.on(s, () => {
    collector.stop();
    server.closeAllConnections();
    server.close(() => process.exit(0));
  });
}
