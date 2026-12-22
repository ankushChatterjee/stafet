// A real server for the tests: `stafet serve --dev` from this checkout's
// build, on a free port, with its own state folder. Needs STAFET_DATABASE_URL
// (scripts/db.sh start prints one) and the binary (STAFET_BIN, or
// target/debug/stafet). Tests use their own channel and agent names, so one
// database serves every run.
import { type ChildProcess, execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { connect } from 'node:tls';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { Stafet } from '../src/index.js';

export interface TestServer {
  url: string;
  admin: Stafet;
  adminToken: string;
  /** A client signed in as `principal`, with a one-hour API key. */
  as(principal: string): Promise<Stafet>;
  /** Registers an agent that takes tasks from user:admin, and signs in as it. */
  agent(name: string, concurrent?: number): Promise<Stafet>;
  /** A second copy on the same database, over TLS with a self-signed certificate: its URL and the certificate. */
  tls(): Promise<{ url: string; cert: string }>;
  stop(): void;
}

export const uid = () => Math.random().toString(36).slice(2, 9);

async function freePort(): Promise<number> {
  return new Promise((ok, fail) => {
    const s = createServer();
    s.listen(0, '127.0.0.1', () => {
      const p = (s.address() as { port: number }).port;
      s.close(() => ok(p));
    });
    s.on('error', fail);
  });
}

export async function startServer(): Promise<TestServer> {
  const bin = process.env.STAFET_BIN ?? resolve(import.meta.dirname, '../../../target/debug/stafet');
  if (!process.env.STAFET_DATABASE_URL) throw new Error('set STAFET_DATABASE_URL (scripts/db.sh start prints one)');
  const home = mkdtempSync(join(tmpdir(), 'stafet-sdk-'));
  const port = await freePort();
  const url = `http://127.0.0.1:${port}`;
  const env = { ...process.env, STAFET_HOME: home, STAFET_BOOTSTRAP_ADMIN: 'user:admin' };
  const child: ChildProcess = spawn(bin, ['serve', '--dev', '--listen', `127.0.0.1:${port}`], { env, stdio: 'ignore' });
  let tlsChild: ChildProcess | undefined;
  const stop = () => {
    tlsChild?.kill('SIGTERM');
    child.kill('SIGTERM');
    rmSync(home, { recursive: true, force: true });
  };
  for (let i = 0; ; i++) {
    try {
      if ((await fetch(`${url}/readyz`)).ok) break;
    } catch {
      // not up yet
    }
    if (i > 200) {
      stop();
      throw new Error('the server did not start');
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  // The dev server signs `user:admin` in as a profile just after it starts;
  // its CLI then mints the admin's key.
  let made: { token: string } | undefined;
  for (let i = 0; !made; i++) {
    try {
      made = JSON.parse(execFileSync(bin, ['api-key', 'new', 'user:admin', '--name', 'sdk-tests', '--ttl', '1d', '--json'], { env: { ...env, STAFET_URL: url }, stdio: ['ignore', 'pipe', 'ignore'] }).toString());
    } catch (e) {
      if (i > 50) {
        stop();
        throw e;
      }
      await new Promise((r) => setTimeout(r, 100));
    }
  }
  const admin = new Stafet({ url, token: made.token });
  const as = async (principal: string) => {
    const k = await admin.request<{ token: string }>('POST', '/api-keys', { body: { principal, ttl: 3600, name: 'test' } });
    return new Stafet({ url, token: k.token });
  };
  const agent = async (name: string, concurrent = 1) => {
    const full = `agent:${name}`;
    await admin.request('PUT', `/agents/${full}`, { body: { owner: 'user:admin', card: { description: 'test' }, takes_from: ['user:admin'], limits: { concurrent } } });
    return as(full);
  };
  const tls = async () => {
    const cert = join(home, 'cert.pem');
    const key = join(home, 'key.pem');
    execFileSync('openssl', ['req', '-x509', '-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes', '-keyout', key, '-out', cert, '-days', '2', '-subj', '/CN=localhost', '-addext', 'subjectAltName=DNS:localhost,IP:127.0.0.1'], { stdio: 'ignore' });
    const p = await freePort();
    tlsChild = spawn(bin, ['serve'], {
      env: { ...env, STAFET_LISTEN: `127.0.0.1:${p}`, STAFET_PUBLIC_URL: `https://localhost:${p}`, STAFET_TLS_CERT_FILE: cert, STAFET_TLS_KEY_FILE: key, STAFET_BOOTSTRAP_FILE: join(home, 'invite-tls') },
      stdio: 'ignore',
    });
    for (let i = 0; i < 200; i++) {
      const ok = await new Promise<boolean>((r) => {
        const s = connect({ host: '127.0.0.1', port: p, servername: 'localhost', ca: readFileSync(cert) }, () => { s.end(); r(true); });
        s.on('error', () => r(false));
      });
      if (ok) return { url: `https://localhost:${p}`, cert };
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error('the TLS server did not start');
  };
  return { url, admin, adminToken: made.token, as, agent, tls, stop };
}
