// What the log adds up to: tasks, agents, counts and times. Pure: events
// go in, views come out, and nothing here does I/O. It is rebuilt from the
// log at every start, so there is no store to migrate or to delete.

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;
export const OPEN = ['waiting', 'ready', 'claimed', 'blocked'];

// Memory stays bounded however long the log is.
const LIMITS = { events: 5000, finished: 5000, samples: 20_000, history: 60, seen: 5000 };

// How an attempt ended. The rest gave the task back, passed it or asked.
const ENDS = { 'task.completed': 'completed', 'task.failed': 'failed', 'task.expired': 'failed' };

// Histogram bounds, in seconds.
const BOUNDS = [0.1, 0.5, 1, 5, 15, 60, 300, 1800, 7200];

class Histogram {
  counts = new Array(BOUNDS.length + 1).fill(0);
  sum = 0;
  add(ms) {
    const s = ms / 1000;
    this.sum += s;
    const i = BOUNDS.findIndex((b) => s <= b);
    this.counts[i < 0 ? BOUNDS.length : i] += 1;
  }
}

export class Model {
  events = []; // the newest, oldest first
  messages = new Map(); // id -> message, for events still held
  tasks = new Map(); // id -> what the events say of it
  actors = new Map(); // principal -> { last, via, kind }
  kinds = new Map(); // kind -> count, over the whole log
  open = { waiting: 0, ready: 0, claimed: 0, blocked: 0 };
  minutes = new Map(); // minute -> counts, and the open tasks as it ended
  pickups = []; // { at, ms }: ready to claimed
  runs = []; // { at, ms }: claimed to completed
  attempts = []; // { at, ms, how, ran }: each claim that ended
  ran = new Map(); // agent -> what its last attempt ran on
  pickupTimes = new Histogram();
  runTimes = new Histogram();
  #finished = []; // ids, oldest first, to forget
  #last = null; // the last cursor applied

  /** Takes one event. False when it was already applied. */
  apply(e) {
    if (e.cursor === this.#last) return false;
    this.#last = e.cursor;
    const at = Date.parse(e.at);
    this.kinds.set(e.kind, (this.kinds.get(e.kind) ?? 0) + 1);
    this.actors.delete(e.actor); // so the newest are last
    this.actors.set(e.actor, { at: e.at, via: e.via, kind: e.kind, channel: e.channel });
    if (this.actors.size > LIMITS.seen) this.actors.delete(this.actors.keys().next().value);
    const m = this.#minute(at);
    if (e.kind === 'message.posted') m.messages += 1;
    if (e.kind.startsWith('task.')) this.#task(e, at, m);
    m.open = { ...this.open };
    this.events.push(e);
    if (this.events.length > LIMITS.events) {
      const gone = this.events.shift();
      if (gone.kind === 'message.posted') this.messages.delete(gone.subject);
    }
    return true;
  }

  #minute(at) {
    const key = Math.floor(at / MINUTE) * MINUTE;
    let m = this.minutes.get(key);
    if (!m) {
      m = { messages: 0, created: 0, completed: 0, failed: 0, open: { ...this.open } };
      this.minutes.set(key, m);
      for (const k of this.minutes.keys()) {
        if (k >= key - DAY) break;
        this.minutes.delete(k);
      }
    }
    return m;
  }

  #task(e, at, m) {
    let t = this.tasks.get(e.subject);
    if (!t) {
      t = { id: e.subject, channel: e.channel, state: null, title: null, created: e.at, history: [] };
      this.tasks.set(t.id, t);
    }
    const before = t.state;
    const d = e.data ?? {};
    t.state = d.state ?? t.state;
    t.assignee = d.assignee ?? t.assignee ?? null;
    t.epoch = d.epoch ?? t.epoch ?? 0;
    t.changed = e.at;
    t.history.push({ kind: e.kind, at: e.at, actor: e.actor, via: e.via, epoch: t.epoch, state: t.state, reason: d.reason ?? d.clock ?? null, ran: d.ran ?? null });
    if (t.history.length > LIMITS.history) t.history.shift();

    if (e.kind === 'task.created') m.created += 1;
    if (e.kind === 'task.completed') m.completed += 1;
    if (e.kind === 'task.failed') m.failed += 1;
    // Each attempt says for itself, so a new one starts with nothing known.
    if (e.kind === 'task.claimed') t.ran = null;
    if (d.ran) {
      t.ran = d.ran;
      this.ran.delete(t.assignee);
      this.ran.set(t.assignee, d.ran);
      if (this.ran.size > LIMITS.seen) this.ran.delete(this.ran.keys().next().value);
    }
    if (t.state === 'claimed' && e.kind === 'task.claimed') {
      if (t.readyAt) this.#sample(this.pickups, this.pickupTimes, at, at - t.readyAt);
      t.claimedAt = at;
      t.holder = { agent: e.actor, via: e.via, since: e.at };
      t.readyAt = null;
    }
    if (t.state !== 'claimed') {
      if (before === 'claimed') {
        this.attempts.push({ at, ms: at - (t.claimedAt ?? at), how: ENDS[e.kind] ?? 'other', ran: t.ran });
        if (this.attempts.length > LIMITS.samples) this.attempts.shift();
      }
      if (e.kind === 'task.completed' && t.claimedAt) this.#sample(this.runs, this.runTimes, at, at - t.claimedAt);
      t.claimedAt = null;
      t.holder = null;
    }
    // Ready again counts from now; being handed to someone else does not.
    if (t.state === 'ready' && before !== 'ready') t.readyAt = at;

    if (before !== t.state) {
      if (OPEN.includes(before)) this.open[before] -= 1;
      if (OPEN.includes(t.state)) this.open[t.state] += 1;
      else this.#retire(t.id);
    }
  }

  #retire(id) {
    this.#finished.push(id);
    while (this.#finished.length > LIMITS.finished) {
      const old = this.tasks.get(this.#finished.shift());
      // Reopened since: it is kept, and retired again when it ends.
      if (old && !OPEN.includes(old.state)) this.tasks.delete(old.id);
    }
  }

  #sample(list, histogram, at, ms) {
    list.push({ at, ms: Math.max(0, ms) });
    histogram.add(Math.max(0, ms));
    if (list.length > LIMITS.samples) list.shift();
  }

  /** A message's text, fetched after its event. */
  message(m) {
    this.messages.set(m.id, m);
    if (m.task) this.detail(m.task);
  }

  /** The server's own view of a task: its title, lease and hold. */
  detail(task) {
    const t = this.tasks.get(task.id);
    if (!t) return;
    t.title = task.title;
    t.owner = task.owner;
    t.attempts = `${task.attempts} of ${task.max_attempts}`;
    t.needs = task.needs;
    // An older answer says nothing about the claim the events know of.
    if (task.epoch !== t.epoch || task.state !== t.state) return;
    t.hold = task.hold;
    t.due = task.due;
    t.lease = task.holder?.lease_until ?? null;
    t.spent = task.spent_usd;
  }

  /** Tasks for the page: every open one, then the newest finished. */
  board(finished = 100) {
    const all = [...this.tasks.values()];
    const open = all.filter((t) => OPEN.includes(t.state));
    const done = all.filter((t) => !OPEN.includes(t.state)).sort(byChanged).slice(0, finished);
    return [...open, ...done];
  }

  /** Counts and times in `bins` equal steps that end at `now`. */
  trends(now, hours) {
    const span = hours * 60 * MINUTE;
    const step = hours <= 1 ? MINUTE : hours <= 6 ? 5 * MINUTE : 15 * MINUTE;
    const end = Math.floor(now / step) * step + step;
    const bins = [];
    const at = new Map();
    for (let t = end - span; t < end; t += step) {
      const b = { t, messages: 0, created: 0, completed: 0, failed: 0, open: null, pickup: [], run: [] };
      bins.push(b);
      at.set(t, b);
    }
    let carried = { waiting: 0, ready: 0, claimed: 0, blocked: 0 };
    for (const [k, m] of this.minutes) {
      const b = at.get(Math.floor(k / step) * step);
      if (!b) {
        if (k < end - span) carried = m.open;
        continue;
      }
      for (const f of ['messages', 'created', 'completed', 'failed']) b[f] += m[f];
      b.open = m.open;
    }
    for (const b of bins) carried = b.open ??= carried;
    for (const [list, f] of [[this.pickups, 'pickup'], [this.runs, 'run']]) {
      for (const s of list) at.get(Math.floor(s.at / step) * step)?.[f].push(s.ms);
    }
    for (const b of bins) {
      b.pickup = { n: b.pickup.length, p50: quantile(b.pickup, 0.5), p95: quantile(b.pickup, 0.95) };
      b.run = { n: b.run.length, p50: quantile(b.run, 0.5), p95: quantile(b.run, 0.95) };
    }
    return { step, bins };
  }

  /** How the attempts that ended in the last `hours` went, for each harness
   *  and model. One that only declared its model is kept apart. */
  models(now, hours) {
    const rows = new Map();
    for (const a of this.attempts) {
      if (a.at <= now - hours * 60 * MINUTE) continue;
      const { harness = null, model = null, reported = false } = a.ran ?? {};
      const key = JSON.stringify([harness, model, reported]);
      let r = rows.get(key);
      if (!r) rows.set(key, (r = { harness, model, reported, attempts: 0, completed: 0, failed: 0, other: 0, ms: [] }));
      r.attempts += 1;
      r[a.how] += 1;
      if (a.how === 'completed') r.ms.push(a.ms);
    }
    return [...rows.values()].sort((a, b) => b.attempts - a.attempts).slice(0, 50)
      .map(({ ms, ...r }) => ({ ...r, run: quantile(ms, 0.5) }));
  }

  /** The figures along the top of the page. */
  summary(now) {
    const hour = now - 60 * MINUTE;
    let completed = 0, messages = 0;
    for (const [k, m] of this.minutes) {
      if (k <= hour) continue;
      completed += m.completed;
      messages += m.messages;
    }
    const pickups = this.pickups.filter((s) => s.at > hour).map((s) => s.ms);
    return { open: this.open, completed, messages, pickup: quantile(pickups, 0.5) };
  }

  /** Prometheus's text format. Counts cover the whole log, so a restart
   *  does not reset them. */
  prometheus(health, agents) {
    const out = [];
    const put = (name, type, help, rows) => {
      out.push(`# HELP ${name} ${help}`, `# TYPE ${name} ${type}`);
      for (const [labels, v] of rows) out.push(`${name}${labels} ${v}`);
    };
    put('stafet_events_total', 'counter', 'Events in the log, by kind.', [...this.kinds].map(([k, n]) => [`{kind="${k.replace(/[^\w.]/g, '_')}"}`, n]));
    put('stafet_tasks_open', 'gauge', 'Open tasks, by state.', OPEN.map((s) => [`{state="${s}"}`, this.open[s]]));
    for (const [name, help, h] of [
      ['stafet_task_pickup_seconds', 'From ready to claimed.', this.pickupTimes],
      ['stafet_task_run_seconds', 'From claimed to completed.', this.runTimes],
    ]) {
      let n = 0;
      const rows = h.counts.map((c, i) => [`_bucket{le="${BOUNDS[i] ?? '+Inf'}"}`, (n += c)]);
      put(name, 'histogram', help, [...rows, ['_sum', h.sum], ['_count', n]]);
    }
    put('stafet_agents_online', 'gauge', 'Registered agents that are online.', [['', agents.filter((a) => a.online).length]]);
    put('stafet_up', 'gauge', 'Whether the server says it is ready.', [['', health.ready ? 1 : 0]]);
    put('stafet_following', 'gauge', 'Whether this collector is connected to the event stream.', [['', health.following ? 1 : 0]]);
    if (health.delay_ms !== null) put('stafet_event_delay_seconds', 'gauge', 'From the newest event to its arrival here.', [['', health.delay_ms / 1000]]);
    return out.join('\n') + '\n';
  }
}

const byChanged = (a, b) => (a.changed < b.changed ? 1 : a.changed > b.changed ? -1 : 0);

export function quantile(values, q) {
  if (!values.length) return null;
  const s = [...values].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.ceil(q * s.length) - 1)];
}
