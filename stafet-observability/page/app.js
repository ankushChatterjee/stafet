// The page: one stream of what happened, drawn. Every value comes from
// agents, webhooks or people, and is put on the page as text, never as HTML.

import { chart, el } from './charts.js';

const $ = (id) => document.getElementById(id);
const FEED = 500;

// The key comes in the link's fragment, which is never sent, and is kept
// for this tab only.
function takeKey() {
  const given = new URLSearchParams(location.hash.slice(1)).get('key');
  if (!given) return false;
  sessionStorage.setItem('key', given);
  history.replaceState(null, '', '#live');
  return true;
}
takeKey();
const api = (path) => fetch(path, { headers: { authorization: `Bearer ${sessionStorage.getItem('key') ?? ''}` } });

const state = {
  ready: false, events: [], messages: new Map(), tasks: new Map(), agents: [], health: {}, summary: null, url: '',
  view: 'live', find: '', channel: '', show: 'all', hours: 1, thread: null,
};

// Words

const VERBS = {
  'task.created': 'created', 'task.ready': 'readied', 'task.claimed': 'took', 'task.running': 'runs', 'task.released': 'gave back', 'task.passed': 'passed on',
  'task.assigned': 'assigned', 'task.blocked': 'blocked', 'task.unblocked': 'unblocked', 'task.completed': 'completed', 'task.failed': 'failed',
  'task.reopened': 'reopened', 'task.canceled': 'canceled', 'task.needs_set': 'changed what it waits for', 'task.expired': 'ran out of time on',
  'agent.applied': 'registered', 'agent.removed': 'removed', 'label.set': 'labelled', 'label.removed': 'unlabelled',
};
const TONE = { 'task.completed': 'good', 'task.blocked': 'warning', 'task.expired': 'warning', 'task.failed': 'critical', 'task.claimed': 's1' };
const verb = (kind) => VERBS[kind] ?? kind;
const PROBLEMS = new Set(['task.blocked', 'task.failed', 'task.expired', 'task.released', 'task.passed']);

const time = (at) => el('time', { datetime: at, title: new Date(at).toLocaleString() }, new Date(at).toLocaleTimeString([], { hour12: false }));
const span = (ms) => {
  if (ms === null || ms === undefined) return 'none yet';
  if (ms < 1000) return `${Math.round(ms)} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s < 10 ? s.toFixed(1) : Math.round(s)} s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${Math.floor(s % 60)}s`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
  return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
};
const since = (at) => span(Math.max(0, Date.now() - Date.parse(at)));
const titleOf = (id) => state.tasks.get(id)?.title ?? state.messages.get(id)?.text?.split('\n')[0] ?? id;
const who = (p) => {
  const [kind, name] = [p.slice(0, p.indexOf(':')), p.slice(p.indexOf(':') + 1)];
  return el('span', {}, el('span', { class: 'dim' }, `${kind} `), el('strong', {}, name));
};

/** What ran an attempt: `claude-code, sonnet`. A model that is only declared says so. */
const ranBy = (r) => r && [r.harness, r.model ? `${r.model}${r.reported ? '' : ' (declared)'}` : 'model not said'].filter(Boolean).join(', ');

// The feed

function wanted(e) {
  if (state.channel && e.channel !== state.channel) return false;
  // A new task's first message says the same, with its words.
  if (state.show === 'all' && e.kind === 'task.created' && state.events.some((x) => x.kind === 'message.posted' && x.subject === e.subject)) return false;
  if (state.show === 'messages' && e.kind !== 'message.posted') return false;
  if (state.show === 'tasks' && !e.kind.startsWith('task.')) return false;
  if (state.show === 'problems' && !PROBLEMS.has(e.kind)) return false;
  if (!state.find) return true;
  const m = state.messages.get(e.subject);
  return [e.actor, e.via, e.channel, e.kind, m?.text, ranBy(e.data?.ran), state.tasks.get(e.subject)?.title].some((s) => s?.toLowerCase().includes(state.find));
}

function entry(e) {
  const row = el('li', { 'data-subject': e.subject });
  row.append(body(e));
  return row;
}

function body(e) {
  const m = e.kind === 'message.posted' ? state.messages.get(e.subject) : null;
  const root = m?.thread ?? e.data?.thread ?? e.subject;
  const via = e.via && el('span', { class: 'dim' }, `on ${e.via}`);
  const where = el('span', { class: 'where' }, e.channel);
  let head, text = null;
  if (e.kind === 'message.posted') {
    head = [who(e.actor), root !== e.subject ? el('span', { class: 'dim' }, 'replied') : m?.task && [el('span', {}, 'asked'), el('strong', {}, m.task.assignee?.replace(/^agent:/, '') ?? 'nobody yet')], where, via];
    text = el('span', { class: 'text' }, m ? m.text || '(no text)' : el('span', { class: 'dim' }, '…'));
  } else {
    const reason = e.data?.reason ?? (e.data?.clock && `${e.data.clock} clock`);
    const task = e.kind.startsWith('task.');
    head = [el('i', { class: `dot ${TONE[e.kind] ?? ''}` }), who(e.actor), verb(e.kind), el('span', {}, task ? titleOf(e.subject) : e.subject), where, via,
      task && e.data?.assignee && ['task.created', 'task.assigned', 'task.passed'].includes(e.kind) && el('span', { class: 'dim' }, `for ${e.data.assignee}`),
      e.data?.ran && el('span', { class: 'dim' }, `with ${ranBy(e.data.ran)}`),
      reason && el('span', { class: 'dim' }, reason)];
  }
  const inside = [time(e.at), el('span', { class: 'head' }, head), text].filter(Boolean);
  const cls = `entry${e.kind === 'message.posted' ? '' : ' task'}`;
  return root.startsWith('msg_') ? el('button', { class: cls, onclick: () => open(root) }, inside) : el('div', { class: cls }, inside);
}

let feed = null; // { list, box, newer, held }

function drawFeed() {
  const list = el('ol', {});
  const newer = el('button', { class: 'newer', hidden: true, onclick: () => { release(); box.scrollTop = 0; } });
  const box = el('div', { class: 'feed panel', tabindex: 0, 'aria-label': 'What happened, newest first' }, newer, list);
  box.addEventListener('scroll', () => { if (box.scrollTop < 8) release(); });
  feed = { list, box, newer, held: [] };
  fillFeed();
  return box;
}

function fillFeed() {
  feed.held = [];
  feed.newer.hidden = true;
  const rows = state.events.filter(wanted).reverse().map(entry);
  feed.list.replaceChildren(...(rows.length ? rows : [el('li', { class: 'empty nothing' }, state.ready ? 'Nothing yet that matches.' : 'Reading the log…')]));
  channels();
}

/** New entries go on top, unless someone has scrolled down to read. */
function add(e) {
  if (!feed?.box.isConnected || !wanted(e)) return;
  if (feed.box.scrollTop >= 8) {
    feed.held.push(e);
    if (feed.held.length > FEED) feed.held.shift();
    feed.newer.textContent = `${feed.held.length} new`;
    feed.newer.hidden = false;
    return;
  }
  feed.list.querySelector('.nothing')?.remove();
  feed.list.prepend(entry(e));
  while (feed.list.children.length > FEED) feed.list.lastChild.remove();
}

function release() {
  const held = feed.held.splice(0);
  feed.newer.hidden = true;
  for (const e of held) feed.list.prepend(entry(e));
  while (feed.list.children.length > FEED) feed.list.lastChild.remove();
}

/** A text or a title arrived after its event. */
function refresh(subject) {
  if (!feed?.box.isConnected) return;
  const events = state.events.filter((e) => e.subject === subject);
  if (state.find && events.some(wanted) && !feed.list.querySelector(`[data-subject="${CSS.escape(subject)}"]`)) return fillFeed();
  for (const row of feed.list.querySelectorAll(`[data-subject="${CSS.escape(subject)}"]`)) {
    const at = row.querySelector('time')?.dateTime;
    const e = events.find((x) => x.at === at);
    if (e && !row.contains(document.activeElement)) row.replaceChildren(body(e));
  }
}

let channelPick = null;
function channels() {
  if (!channelPick) return;
  const names = [...new Set(state.events.map((e) => e.channel))].sort();
  if (state.channel && !names.includes(state.channel)) names.push(state.channel);
  if (names.join() === channelPick.dataset.names) return;
  channelPick.dataset.names = names.join();
  channelPick.replaceChildren(el('option', { value: '' }, 'Every channel'), ...names.map((n) => el('option', { value: n, selected: n === state.channel }, n)));
}

const select = (label, value, options, set) => el('select', { 'aria-label': label, onchange: (e) => set(e.target.value) },
  Object.entries(options).map(([v, text]) => el('option', { value: v, selected: String(value) === v }, text)));

function live() {
  channelPick = el('select', { 'aria-label': 'Channel', onchange: (e) => { state.channel = e.target.value; fillFeed(); } });
  const tools = el('div', { class: 'tools' },
    el('input', { type: 'search', placeholder: 'Find a name or words', 'aria-label': 'Find', value: state.find, oninput: (e) => { state.find = e.target.value.trim().toLowerCase(); fillFeed(); } }),
    channelPick,
    select('What to show', state.show, { all: 'Everything', messages: 'Messages', tasks: 'Task changes', problems: 'Problems' }, (v) => { state.show = v; fillFeed(); }));
  const side = el('div', { class: 'side' });
  $('view').replaceChildren(el('div', { class: 'live' }, el('section', {}, tools, drawFeed()), side));
  draw.side = () => side.replaceChildren(
    group('Needs a person', byState('blocked'), 'Nobody is waited for.'),
    group('Working now', byState('claimed'), 'No agent has a task.'),
    group('Waiting for an agent', byState('ready'), 'Nothing is waiting.'),
    agents());
  draw.side();
}

const byState = (...s) => [...state.tasks.values()].filter((t) => s.includes(t.state)).sort((a, b) => (a.changed < b.changed ? -1 : 1));

function item(t) {
  const lines = { blocked: `for ${since(t.changed)}`, ready: `for ${since(t.changed)}`, waiting: `for ${t.needs?.length ?? 'other'} tasks` };
  const held = t.holder && [el('span', {}, t.holder.agent), el('span', { class: 'num' }, since(t.holder.since)), t.ran && el('span', {}, ranBy(t.ran))];
  const late = t.lease && t.state === 'claimed' && Date.parse(t.lease) < Date.now();
  return el('li', {}, el('button', { class: 'item', onclick: () => open(t.id) },
    el('span', { class: 'title' }, t.title ?? t.id),
    t.hold && el('span', { class: 'said' }, t.hold.text),
    el('span', { class: 'meta' }, el('span', {}, t.channel), held ?? el('span', {}, t.assignee ?? ''), lines[t.state] && el('span', { class: 'num' }, lines[t.state]),
      late && el('span', {}, el('i', { class: 'dot warning' }), ' lease ran out'))));
}

const group = (name, tasks, none) => el('section', { class: 'panel' },
  el('h2', {}, name, el('span', { class: 'dim num' }, String(tasks.length))),
  tasks.length ? el('ul', {}, tasks.slice(0, 8).map(item), tasks.length > 8 && el('li', { class: 'empty' }, `and ${tasks.length - 8} more`)) : el('p', { class: 'empty' }, none));

function agents() {
  const online = state.agents.filter((a) => a.online).length;
  return el('section', { class: 'panel' }, el('h2', {}, 'Agents', el('span', { class: 'dim num' }, `${online} online`)),
    state.agents.length ? el('ul', {}, state.agents.map((a) => el('li', { class: 'agent', title: a.about },
      el('i', { class: `dot ${a.online ? 'good' : ''}` }),
      el('span', {}, a.name.replace('agent:', ''), el('span', { class: 'dim' }, a.online ? '' : a.online === null ? ', not registered' : ', offline'), a.ran && el('span', { class: 'ran dim' }, ranBy(a.ran))),
      el('span', { class: 'dim num' }, a.claimed ? `${a.claimed}${a.limit ? ` of ${a.limit}` : ''} tasks` : a.last ? `${since(a.last.at)} ago` : 'never seen')))) : el('p', { class: 'empty' }, 'None registered.'));
}

// Tasks

function tasks() {
  const box = el('div', { class: 'columns' });
  $('view').replaceChildren(box);
  const column = (name, list) => el('section', { class: 'panel column' }, el('h2', {}, name, el('span', { class: 'dim num' }, String(list.length))), el('ul', {}, list.slice(0, 50).map(item), list.length > 50 && el('li', { class: 'empty' }, `and ${list.length - 50} more`)));
  draw.side = () => box.replaceChildren(
    column('Waiting on tasks', byState('waiting')), column('Ready', byState('ready')), column('Claimed', byState('claimed')),
    column('Blocked', byState('blocked')), column('Finished lately', byState('completed', 'failed', 'canceled').reverse()));
  draw.side();
}

// Trends

function trends() {
  const boxes = Array.from({ length: 4 }, () => el('section', { class: 'panel chart' }));
  const table = el('section', { class: 'panel chart' });
  let drawn = [];
  $('view').replaceChildren(
    el('div', { class: 'tools' }, select('Time range', state.hours, { 1: 'Last hour', 6: 'Last 6 hours', 24: 'Last 24 hours' }, (v) => { state.hours = Number(v); load(true); })),
    el('div', { class: 'trends' }, boxes, table));
  const load = async (force) => {
    if (!boxes[0].isConnected && drawn.length) return;
    if (!force && drawn.some((c) => c.busy())) return; // someone is reading one
    const r = await api(`/api/trends?hours=${state.hours}`).catch(() => null);
    if (!r?.ok) return;
    const { step, bins, models } = await r.json();
    table.replaceChildren(...modelTable(models));
    const each = step === 60_000 ? 'minute' : `${step / 60_000} minutes`;
    drawn = [
      chart(boxes[0], { title: 'Tasks', about: `Counted each ${each}.`, bins, series: [{ name: 'created', value: (b) => b.created }, { name: 'failed', value: (b) => b.failed }, { name: 'completed', value: (b) => b.completed }] }),
      chart(boxes[1], { title: 'Messages', about: `Posted each ${each}.`, bins, columns: true, series: [{ name: 'messages', value: (b) => b.messages }] }),
      chart(boxes[2], { title: 'Open tasks', about: `As each ${each} ended.`, bins, series: [{ name: 'ready', value: (b) => b.open.ready }, { name: 'blocked', value: (b) => b.open.blocked }, { name: 'claimed', value: (b) => b.open.claimed }] }),
      chart(boxes[3], { title: 'Time to be picked up', about: 'From ready to claimed. Gaps had no claims.', bins, whole: false, format: (v) => (v === 0 ? '0' : span(v)), series: [{ name: 'half within', value: (b) => b.pickup.p50 }, { name: '95% within', value: (b) => b.pickup.p95 }] }),
    ];
  };
  load(true);
  draw.slow = load;
}

function modelTable(rows) {
  const cells = (tag, list) => el('tr', {}, list.map((v) => el(tag, tag === 'th' ? { scope: 'col' } : {}, v)));
  const about = 'Attempts that ended in this time. Declared means the agent names the model, and nothing confirmed that it ran.';
  return [el('h2', {}, 'Harnesses and models'), el('p', {}, about), rows.length
    ? el('div', { class: 'scroll' }, el('table', {}, el('thead', {}, cells('th', ['Ran on', 'Attempts', 'Completed', 'Failed', 'Gave back or asked', 'Half done within'])),
      el('tbody', {}, rows.map((r) => cells('td', [ranBy(r), r.attempts, r.completed, r.failed, r.other, r.run === null ? '–' : span(r.run)].map(String))))))
    : el('p', {}, 'No attempt ended yet.')];
}

// A thread

let close = () => {};
addEventListener('keydown', (e) => { if (e.key === 'Escape') close(); });

async function open(id) {
  state.thread = id;
  const back = document.activeElement;
  const box = $('thread');
  close = () => {
    close = () => {};
    state.thread = null;
    box.hidden = true;
    box.replaceChildren();
    back?.focus?.();
  };
  let posts = [], next = null, hist = [];
  const load = async (after = 0) => {
    const r = await api(`/api/threads/${id}?after=${after}`).catch(() => null);
    const got = await r?.json().catch(() => null);
    if (state.thread !== id) return;
    if (!r?.ok) return box.replaceChildren(top('Cannot show this thread'), el('p', {}, got?.error ?? 'The page lost its server.'));
    posts = after ? [...posts, ...got.messages] : got.messages;
    next = got.next;
    hist = got.history;
    show();
  };
  const top = (title) => el('div', { class: 'top' }, el('h2', {}, title), el('button', { onclick: () => close() }, 'Close'));
  const show = () => {
    const root = posts[0], t = root?.task;
    const facts = t && [['State', t.state], ['Channel', t.channel], ['Owner', t.owner], ['Assignee', t.assignee],
      t.holder && ['Held by', `${t.holder.agent}${t.holder.via ? ` on ${t.holder.via}` : ''}`], t.holder && ['Lease until', new Date(t.holder.lease_until).toLocaleTimeString()],
      ranBy(t.holder ? t.holder.ran : t.outcome?.ran) && ['Ran on', ranBy(t.holder ? t.holder.ran : t.outcome.ran)],
      ['Attempts', `${t.attempts} of ${t.max_attempts}`], t.needs.length && ['Waits for', t.needs.map(titleOf).join(', ')],
      t.deadline && ['Deadline', new Date(t.deadline).toLocaleString()], t.spent_usd > 0 && ['Spent', `$${t.spent_usd.toFixed(2)}`], t.hold && [t.hold.kind, t.hold.text]].filter(Boolean);
    const keep = box.scrollTop, focused = box.contains(document.activeElement);
    box.replaceChildren(top(t ? t.title : root?.channel ?? 'Thread'),
      facts ? el('dl', { class: 'facts' }, facts.map(([k, v]) => [el('dt', {}, k), el('dd', {}, String(v))])) : '',
      el('p', {}, el('a', { href: `${state.url}/#/tasks/${id}`, target: '_blank', rel: 'noopener noreferrer' }, 'Open in Stafet'), el('span', { class: 'dim' }, ' to answer or change it')),
      ...(hist.length ? [el('h3', {}, 'What happened'), el('ol', { class: 'steps' }, hist.map((h, i) => el('li', {}, time(h.at),
        el('span', { class: 'dim num' }, i ? `+${span(Date.parse(h.at) - Date.parse(hist[i - 1].at))}` : ''),
        el('span', {}, el('i', { class: `dot ${TONE[h.kind] ?? ''}` }), ' ', who(h.actor), ` ${verb(h.kind)}`, h.kind === 'task.claimed' ? ` it, claim ${h.epoch}` : '', h.ran ? el('span', { class: 'dim' }, ` with ${ranBy(h.ran)}`) : '', h.reason ? el('span', { class: 'dim' }, ` ${h.reason}`) : ''))))] : []),
      el('h3', {}, 'Messages'),
      ...posts.map((m) => el('article', { class: 'post' }, el('div', {}, who(m.author), ' ', time(m.at), m.via && el('span', { class: 'dim' }, ` on ${m.via}`)),
        el('p', { class: 'body' }, m.text || '(no text)'), m.data && !(m.data.action && Object.keys(m.data).length === 1) && el('pre', {}, JSON.stringify(m.data, null, 2)), m.files.length > 0 && el('p', { class: 'dim' }, `${m.files.length} files`))),
      next ? el('button', { onclick: () => load(next) }, 'Load more') : '');
    box.scrollTop = keep;
    if (focused) box.querySelector('button').focus({ preventScroll: true });
  };
  box.hidden = false;
  box.replaceChildren(top('Loading…'));
  box.querySelector('button').focus();
  let soon = null;
  draw.thread = (thread) => {
    if (thread !== id || state.thread !== id || next !== null && posts.length > 200) return;
    clearTimeout(soon);
    soon = setTimeout(() => { if (state.thread === id) load(); }, 400);
  };
  await load();
}

// Frame

const draw = { side: () => {}, slow: () => {}, thread: () => {} };

function health() {
  const h = state.health;
  const [tone, text] = !h.ready ? ['critical', 'The server does not answer'] : !h.following ? ['warning', `Not following: ${h.why ?? 'connecting'}`]
    : ['good', `Live${h.delay_ms !== null ? `, last event ${span(h.delay_ms)} late` : ''}`];
  const line = `${tone}${text}`;
  if ($('health').dataset.line === line) return;
  $('health').dataset.line = line;
  $('health').replaceChildren(el('i', { class: `dot ${tone}` }), text);
}

function figures() {
  const s = state.summary;
  if (!s) return;
  const rows = [['Needs a person', s.open.blocked], ['Working', s.open.claimed], ['Ready', s.open.ready], ['Waiting on tasks', s.open.waiting],
    ['Completed, last hour', s.completed], ['Messages, last hour', s.messages], ['Picked up in', s.pickup === null ? '–' : span(s.pickup)]];
  $('figures').replaceChildren(...rows.map(([k, v]) => el('div', {}, el('dt', {}, k), el('dd', {}, typeof v === 'number' ? v.toLocaleString() : v))));
}

const VIEWS = { live, tasks, trends };
function route() {
  const name = location.hash.slice(1);
  state.view = VIEWS[name] ? name : 'live';
  draw.side = draw.slow = () => {};
  for (const a of document.querySelectorAll('nav a')) a.dataset.view === state.view ? a.setAttribute('aria-current', 'page') : a.removeAttribute('aria-current');
  VIEWS[state.view]();
}

let dirty = false;
const later = () => { dirty = true; };
const take = {
  all(s) {
    Object.assign(state, { ready: s.ready, events: s.events, agents: s.agents, health: s.health, url: s.url });
    state.messages = new Map(s.messages.map((m) => [m.id, m]));
    state.tasks = new Map(s.tasks.map((t) => [t.id, t]));
    health();
    if (state.view !== 'trends') route();
  },
  event(e) {
    state.events.push(e);
    if (state.events.length > FEED) {
      const gone = state.events.shift();
      if (gone.kind === 'message.posted') state.messages.delete(gone.subject);
    }
    add(e);
    channels();
    draw.thread(e.data?.thread ?? e.subject);
  },
  message(m) { state.messages.set(m.id, m); refresh(m.id); },
  task(t) {
    const old = state.tasks.get(t.id);
    state.tasks.set(t.id, t);
    if (old?.title !== t.title) refresh(t.id);
    const done = [...state.tasks.values()].filter((x) => ['completed', 'failed', 'canceled'].includes(x.state));
    if (done.length > 200) for (const x of done.sort((a, b) => (a.changed < b.changed ? -1 : 1)).slice(0, done.length - 100)) state.tasks.delete(x.id);
    later();
  },
  agents(a) { state.agents = a; later(); },
  health(h) { state.health = h; health(); },
  summary(s) { state.summary = s; figures(); },
};

/** Draws the lists once a second, not under a pointer or the keyboard. */
setInterval(() => {
  const view = $('view');
  const using = view.contains(document.activeElement) && document.activeElement.matches('.item');
  if (!using && (dirty || state.view !== 'trends')) draw.side();
  dirty = false;
}, 1000);
setInterval(() => draw.slow(), 5000);

async function connect() {
  let wait = 500;
  for (;;) {
    try {
      const r = await api('/api/stream');
      if (r.status === 401) {
        $('view').replaceChildren(el('p', {}, 'Open the link that ', el('code', {}, 'stafet-observability/up'), ' printed. It holds the key this page needs.'));
        return;
      }
      if (!r.ok) throw new Error();
      wait = 500;
      const reader = r.body.pipeThrough(new TextDecoderStream()).getReader();
      for (let buf = ''; ;) {
        const { done, value } = await reader.read();
        if (done) break;
        const parts = (buf + value).split('\n\n');
        buf = parts.pop();
        for (const p of parts) {
          const [type, data] = p.split('\n');
          take[type.slice(7)]?.(JSON.parse(data.slice(6)));
        }
      }
    } catch { /* below */ }
    state.health = {};
    $('health').dataset.line = '';
    $('health').replaceChildren(el('i', { class: 'dot critical' }), 'This page lost stafet-observability/up; trying again');
    await new Promise((f) => setTimeout(f, wait));
    wait = Math.min(wait * 2, 5000);
  }
}

addEventListener('hashchange', () => {
  if (takeKey()) return location.reload();
  close();
  route();
});
route();
connect();
