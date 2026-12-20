// Follows the log into the model, fetches what events only point at (a
// message's text, a task's title and lease), and tells its listeners.

import { EventEmitter } from 'node:events';
import { Model, OPEN } from './model.js';

const SERVER = 'agent:stafet'; // who the server's own clocks act as
const FETCHES = 8; // at once
const BACKLOG = 2000; // fetches waiting; the oldest give way
const CATCH_UP = 300; // messages whose text is fetched for events from before

export class Collector extends EventEmitter {
  model = new Model();
  agents = [];
  health = { ready: false, ready_ms: null, following: false, why: 'starting', delay_ms: null };
  #board;
  #stop = new AbortController();
  #queue = new Map(); // key -> work; one per message or task
  #busy = 0;
  #started = Date.now();
  #caughtUp = false;
  #timers = [];

  constructor(board) {
    super();
    this.setMaxListeners(0);
    this.#board = board;
  }

  start() {
    this.#every(5000, () => this.#probe());
    this.#every(5000, () => this.#directory());
    this.#follow();
  }

  stop() {
    this.#stop.abort();
    this.#timers.forEach(clearInterval);
  }

  #every(ms, work) {
    work();
    this.#timers.push(setInterval(work, ms));
  }

  async #follow() {
    let quiet;
    const status = (following, why = null) => {
      this.#health({ following, why });
      // Nothing for a moment after connecting: the log has been read.
      if (following) quiet = setTimeout(() => this.#catchUp(), 1000);
    };
    for await (const e of this.#board.follow(this.#stop.signal, status)) {
      const live = Date.parse(e.at) >= this.#started;
      if (!this.#caughtUp) {
        clearTimeout(quiet);
        if (live) this.#catchUp();
        else quiet = setTimeout(() => this.#catchUp(), 1000);
      }
      if (!this.model.apply(e)) continue;
      if (!this.#caughtUp) continue;
      if (live) this.health.delay_ms = Math.max(0, Date.now() - Date.parse(e.at));
      this.emit('event', e);
      const t = e.kind.startsWith('task.') && this.model.tasks.get(e.subject);
      if (t) this.emit('task', t);
      this.#details(e);
    }
  }

  #catchUp() {
    if (this.#caughtUp || this.#stop.signal.aborted) return;
    this.#caughtUp = true;
    const posts = this.model.events.filter((e) => e.kind === 'message.posted').slice(-CATCH_UP);
    for (const e of posts.reverse()) this.#details(e);
    for (const t of this.model.board(100)) this.#task(t.id);
    this.emit('reset');
  }

  #details(e) {
    if (e.kind === 'message.posted') this.#fetch(`m:${e.subject}`, () => this.#message(e.subject));
    if (e.kind.startsWith('task.')) this.#task(e.subject);
  }

  async #message(id) {
    this.model.message(await this.#board.get(`/messages/${id}`));
    this.emit('message', this.model.messages.get(id));
  }

  #task(id) {
    this.#fetch(`t:${id}`, async () => {
      this.model.detail(await this.#board.get(`/tasks/${id}`));
      const t = this.model.tasks.get(id);
      if (t) this.emit('task', t);
    });
  }

  /** Runs `work` soon, once, however often it is asked for meanwhile. */
  #fetch(key, work) {
    this.#queue.delete(key);
    this.#queue.set(key, work);
    if (this.#queue.size > BACKLOG) this.#queue.delete(this.#queue.keys().next().value);
    this.#drain();
  }

  #drain() {
    while (this.#busy < FETCHES && this.#queue.size && !this.#stop.signal.aborted) {
      const [key, work] = this.#queue.entries().next().value;
      this.#queue.delete(key);
      this.#busy += 1;
      // A failed one is not tried again: its event still shows, without text.
      work().catch(() => {}).finally(() => {
        this.#busy -= 1;
        this.#drain();
      });
    }
  }

  async #probe() {
    this.#health(await this.#board.ready());
    // Leases move with renewals, which are not events.
    for (const t of this.model.board(0)) if (t.state === 'claimed') this.#task(t.id);
  }

  async #directory() {
    try {
      this.agents = (await this.#board.get('/agents')).agents;
      this.emit('agents', this.people());
    } catch { /* the probe says why */ }
  }

  #health(change) {
    Object.assign(this.health, change);
    this.emit('health', this.health);
  }

  /** Registered agents, and those only seen at work, such as the helper's. */
  people() {
    const seen = this.model.actors;
    const known = new Set(this.agents.map((a) => a.name));
    // What it declares, until an attempt has said what it ran on.
    const declared = (run) => run && { harness: run.harness ?? 'command', model: run.model ?? null, reported: false };
    const brief = (name, a) => ({ name, ran: this.model.ran.get(name) ?? declared(a?.run) ?? null, online: a?.online ?? null, claimed: a?.claimed ?? null, limit: a?.limits?.concurrent ?? null, about: a?.card?.description ?? null, last: seen.get(name) ?? null });
    return [
      ...this.agents.map((a) => brief(a.name, a)),
      ...[...seen.keys()].filter((n) => n.startsWith('agent:') && n !== SERVER && !known.has(n)).slice(-200).map((n) => brief(n)),
    ];
  }

  snapshot() {
    const events = this.model.events.slice(-500);
    const messages = events.map((e) => this.model.messages.get(e.subject)).filter(Boolean);
    return { ready: this.#caughtUp, events, messages, tasks: this.model.board(), agents: this.people(), health: this.health, open: OPEN };
  }
}
