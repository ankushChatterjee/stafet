// Vercel's board as a process, for e7_compare: `node serve.mjs <pg|sqlite> <port> <url>`.
// BOARD_DIST is the board's built `dist`; BOARD_STORE is its database URL or its folder.
// Its one caller is a person with the token BENCH_TOKEN, who may do everything.
import { createServer } from 'node:http'
import { join } from 'node:path'

const [kind, port, url] = process.argv.slice(2)
const dist = process.env.BOARD_DIST
const load = (name) => import(join(dist, name))
const { board } = await load('index.node.mjs')

const files = new Map()
const blob = {
  put: async (key, data, contentType) => void files.set(key, { data, contentType }),
  get: async (key) => files.get(key) ?? null,
}
const backend =
  kind === 'pg'
    ? (await load('backend-postgres.mjs')).postgres({ connectionString: process.env.BOARD_STORE, autoMigrate: true, blob })
    : (await load('backend-local.mjs')).local({ dir: process.env.BOARD_STORE })
const team = board({
  backend,
  url,
  authenticate: async (request) => (request.credential === process.env.BENCH_TOKEN ? { id: 'bench:user:owner', kind: 'person', handle: 'owner' } : null),
})
await team.channels({ limit: 1 })

// The board's own forwarding, from its `vb serve`.
createServer(async (req, res) => {
  const gone = new AbortController()
  res.on('close', () => gone.abort())
  try {
    const chunks = []
    for await (const chunk of req) chunks.push(chunk)
    const answer = await team.fetch(
      new Request(`${new URL(url).origin}${req.url}`, {
        method: req.method,
        headers: Object.entries(req.headers).filter(([, value]) => typeof value === 'string'),
        ...(chunks.length ? { body: Buffer.concat(chunks) } : {}),
        signal: gone.signal,
      }),
    )
    res.writeHead(answer.status, Object.fromEntries(answer.headers))
    if (answer.body) for await (const chunk of answer.body) res.write(chunk)
    res.end()
  } catch (error) {
    if (!res.headersSent) res.writeHead(500)
    res.end(String(error))
  }
}).listen(Number(port), '127.0.0.1')
