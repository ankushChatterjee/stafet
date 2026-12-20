// The Stafet web view. Plain script, no build step. Everything the server
// sends is agent or webhook content, so it is only ever put on the page as
// text (textContent); nothing here builds HTML from a string.
'use strict';

const KEY = 'stafet.session';
const $ = (id) => document.getElementById(id);
const view = $('view');

// ---------- small DOM helpers ----------

// h('a', {href, class}, child, ...): children are nodes or text.
function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === false || v == null) continue;
    if (k.startsWith('on')) throw new Error('no handlers through attributes');
    el.setAttribute(k, v === true ? '' : String(v));
  }
  for (const k of kids.flat(Infinity)) {
    if (k == null || k === false) continue;
    el.append(k instanceof Node ? k : document.createTextNode(String(k)));
  }
  return el;
}

// Text with bare http(s) URLs made into links. Nothing else is interpreted:
// a "[x](javascript:...)" stays as the characters it is.
function rich(text) {
  const out = [];
  const re = /https?:\/\/[^\s<>"'`]+/g;
  let last = 0, m;
  while ((m = re.exec(String(text)))) {
    let url = m[0].replace(/[).,;:!?\]}]+$/, '');
    const href = safeUrl(url);
    out.push(String(text).slice(last, m.index));
    out.push(href ? h('a', { href, rel: 'noopener noreferrer nofollow', target: '_blank' }, url) : url);
    last = m.index + url.length;
    re.lastIndex = last;
  }
  out.push(String(text).slice(last));
  return out;
}

function safeUrl(s) {
  try {
    const u = new URL(s);
    return u.protocol === 'http:' || u.protocol === 'https:' ? u.href : null;
  } catch { return null; }
}

function ago(iso) {
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return '';
  const s = Math.round((Date.now() - t) / 1000);
  const f = (n, u) => `${n}${u}`;
  if (s < 0) return 'in ' + span(-s);
  if (s < 5) return 'just now';
  return span(s) + ' ago';
  function span(x) {
    if (x < 60) return f(x, 's');
    if (x < 3600) return f(Math.round(x / 60), 'm');
    if (x < 86400) return f(Math.round(x / 3600), 'h');
    return f(Math.round(x / 86400), 'd');
  }
}

function when(iso) {
  return iso ? h('time', { datetime: iso, title: iso }, ago(iso)) : '';
}

function badge(state) { return h('span', { class: 'badge ' + state }, state); }

function errorBox(e) {
  const box = h('div', { class: 'error', role: 'alert' }, e.code ? `${e.code}: ${e.message}` : e.message || String(e));
  if (e.hint) box.append(h('span', { class: 'hint' }, e.hint));
  return box;
}

// ---------- session and API ----------

let session = null; // {token, refresh, principal}
let wellKnown = null;
let me = null;      // whoami

function load() {
  try { session = JSON.parse(sessionStorage.getItem(KEY)); } catch { session = null; }
}
function save() {
  if (session) sessionStorage.setItem(KEY, JSON.stringify(session));
  else sessionStorage.removeItem(KEY);
}

class ApiError extends Error {
  constructor(status, body) {
    const e = (body && body.error) || {};
    super(e.message || `The server answered ${status}`);
    this.status = status; this.code = e.code || 'http_' + status; this.hint = e.hint; this.data = e.data;
  }
}

async function api(method, path, body, opts = {}) {
  const headers = { accept: 'application/json' };
  if (session && !opts.anon) headers.authorization = 'Bearer ' + session.token;
  if (body !== undefined) headers['content-type'] = 'application/json';
  if (method !== 'GET') headers['idempotency-key'] = crypto.randomUUID();
  let res;
  try {
    res = await fetch((opts.root ? '' : '/v1') + path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal: opts.signal, cache: 'no-store', credentials: 'omit' });
  } catch (e) {
    if (e.name === 'AbortError') throw e;
    throw Object.assign(new Error('Cannot reach the server. ' + e.message), { code: 'unreachable' });
  }
  if (res.status === 401 && session && !opts.anon && !opts.retried && await refresh()) {
    return api(method, path, body, { ...opts, retried: true });
  }
  const text = await res.text();
  let json = null;
  try { json = text ? JSON.parse(text) : null; } catch { /* a proxy's page */ }
  if (!res.ok) {
    const err = new ApiError(res.status, json);
    if (!json) err.message = `${res.status} ${res.statusText}: ${text.slice(0, 200)}`;
    if (res.status === 401 && !opts.anon && session) signOut(err.message);
    throw err;
  }
  return json;
}

// One refresh at a time; the refresh token rotates, so a second use would
// look like theft and revoke the login.
let refreshing = null;
function refresh() {
  if (!session || !session.refresh) return Promise.resolve(false);
  refreshing ||= api('POST', '/auth/token', { grant: 'refresh', refresh_token: session.refresh }, { anon: true })
    .then((t) => { session = { ...session, token: t.access_token, refresh: t.refresh_token || null }; save(); return true; })
    .catch(() => false)
    .finally(() => { refreshing = null; });
  return refreshing;
}

function signOut(message) {
  if (session && message === undefined) api('POST', '/auth/revoke', {}).catch(() => {});
  session = null; me = null; save();
  stopStream();
  showSignIn(typeof message === 'string' ? message : '');
}

// ---------- sign in ----------

async function showSignIn(note) {
  $('top').hidden = true;
  view.replaceChildren(h('p', { class: 'muted' }, 'Loading'));
  try { wellKnown ||= await api('GET', '/.well-known/stafet', undefined, { anon: true, root: true }); } catch { wellKnown = { login: [] }; }
  const oidc = (wellKnown.login || []).find((l) => l.kind === 'oidc');
  const input = h('input', { id: 'tok', type: 'password', autocomplete: 'off', spellcheck: 'false', required: true });
  const err = h('div');
  const form = h('form', { class: 'stack' },
    h('label', { for: 'tok' }, 'Access token'),
    input,
    h('p', { class: 'muted' }, 'Paste a token from stafet api-key new, or an access token. It stays in this tab and is gone when you close it.'),
    h('div', { class: 'buttons' }, h('button', { class: 'primary', type: 'submit' }, 'Sign in')));
  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    session = { token: input.value.trim(), refresh: null };
    input.value = '';
    err.replaceChildren();
    try { await start(); } catch (e) { session = null; save(); err.replaceChildren(errorBox(e)); }
  });
  const card = h('section', { class: 'signin' }, h('h1', null, 'Stafet'),
    h('p', { class: 'sub' }, wellKnown.url || location.origin), note ? errorBox({ message: note }) : null);
  if (oidc) {
    const b = h('button', { class: 'primary', type: 'button' }, 'Sign in with ' + hostOf(oidc.issuer));
    b.addEventListener('click', async () => {
      try { await beginOidc(oidc); } catch (e) { err.replaceChildren(errorBox(e)); }
    });
    card.append(h('div', { class: 'buttons' }, b), h('p', { class: 'muted' }, 'or paste a token'));
  }
  card.append(form, err);
  view.replaceChildren(card);
  (oidc ? view.querySelector('button') : input).focus();
}

function hostOf(u) { try { return new URL(u).host; } catch { return 'your provider'; } }

const b64url = (buf) => btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const random = (n = 32) => b64url(crypto.getRandomValues(new Uint8Array(n)));

// Code flow with PKCE, back to this page. The code in the URL is single use
// and useless without the verifier, which never leaves this tab.
async function beginOidc(m) {
  const base = m.issuer.replace(/\/$/, '');
  const disc = await (await fetch(base + '/.well-known/openid-configuration', { credentials: 'omit' })).json();
  const { nonce } = await api('POST', '/auth/challenge', {}, { anon: true });
  const verifier = random(48), state = random();
  const challenge = b64url(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier)));
  sessionStorage.setItem('stafet.oidc', JSON.stringify({ verifier, state, token_endpoint: disc.token_endpoint, client_id: m.client_id }));
  const u = new URL(disc.authorization_endpoint);
  u.search = new URLSearchParams({
    response_type: 'code', client_id: m.client_id, redirect_uri: location.origin + '/',
    scope: (m.scopes || ['openid']).join(' '), state, nonce, code_challenge: challenge, code_challenge_method: 'S256',
  }).toString();
  location.assign(u.href);
}

async function finishOidc(params) {
  const saved = JSON.parse(sessionStorage.getItem('stafet.oidc') || 'null');
  sessionStorage.removeItem('stafet.oidc');
  history.replaceState(null, '', location.pathname + location.hash);
  if (!saved || saved.state !== params.get('state')) throw new Error('The sign-in answer did not match this tab. Try again.');
  if (params.get('error')) throw new Error(params.get('error_description') || params.get('error'));
  const res = await fetch(saved.token_endpoint, {
    method: 'POST', credentials: 'omit',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ grant_type: 'authorization_code', code: params.get('code'), redirect_uri: location.origin + '/', client_id: saved.client_id, code_verifier: saved.verifier }),
  });
  const j = await res.json();
  if (!res.ok || !j.id_token) throw new Error(j.error_description || j.error || 'The provider gave no ID token.');
  const t = await api('POST', '/auth/token', { grant: 'id_token', id_token: j.id_token }, { anon: true });
  session = { token: t.access_token, refresh: t.refresh_token || null };
  save();
}

// ---------- start ----------

async function start() {
  me = await api('GET', '/auth/whoami');
  save();
  $('me').textContent = me.principal;
  $('me').title = me.principal;
  $('top').hidden = false;
  startStream();
  route();
}

// ---------- routing and views ----------

let current = null; // {update, abort}
let tick = 0;

window.addEventListener('hashchange', route);

function route() {
  if (!me) return;
  if (current) current.abort.abort();
  const abort = new AbortController();
  const parts = location.hash.replace(/^#\/?/, '').split('/').filter(Boolean).map(decodeURIComponent);
  const [a, ...rest] = parts;
  let make, nav = a || 'needs';
  if (!a) make = needsView;
  else if (a === 'tasks' && rest[0]) make = () => taskView(rest[0]);
  else if (a === 'tasks') make = tasksView;
  else if (a === 'channels' && rest.length) make = () => channelView(rest.join('/'));
  else if (a === 'channels') make = channelsView;
  else if (a === 'agents') make = agentsView;
  else if (a === 'routing') make = routingView;
  else make = () => ({ shell: h('p', { class: 'empty' }, 'No such page.'), update: async () => {} });
  for (const l of document.querySelectorAll('#nav a')) {
    if (l.dataset.nav === nav) l.setAttribute('aria-current', 'page'); else l.removeAttribute('aria-current');
  }
  const v = make();
  view.classList.toggle('wide', !!v.wide);
  current = { view: v, abort };
  const mine = ++tick;
  view.replaceChildren(v.shell);
  view.focus({ preventScroll: true });
  window.scrollTo(0, 0);
  run(v, abort.signal, mine);
}

// Runs a view's update. A failure shows the server's own words at the top
// and keeps what was there; the next success clears it.
async function run(v, signal, mine) {
  try {
    await v.update(signal);
    if (mine === tick) v.shell.querySelectorAll(':scope > .error').forEach((e) => e.remove());
  } catch (e) {
    if (e.name === 'AbortError' || mine !== tick) return;
    v.shell.querySelectorAll(':scope > .error').forEach((x) => x.remove());
    v.shell.prepend(errorBox(e));
  }
}

// Events refresh what is on screen, not more often than every 400 ms.
let pending = null;
function changed() {
  if (pending || !current) return;
  pending = setTimeout(() => {
    pending = null;
    if (!current) return;
    refreshCount();
    run(current.view, current.abort.signal, tick);
  }, 400);
}

const q = (o) => {
  const s = new URLSearchParams(Object.entries(o).filter(([, v]) => v != null && v !== '')).toString();
  return s ? '?' + s : '';
};
const seg = (p) => p.split('/').map(encodeURIComponent).join('/');

function taskRow(t, why) {
  return h('li', null, h('a', { class: 'row', href: '#/tasks/' + encodeURIComponent(t.id) },
    h('div', { class: 'title' }, badge(t.state), t.title || '(no title)'),
    h('div', { class: 'meta' },
      h('span', null, t.channel), h('span', null, '→ ' + t.assignee),
      t.due ? h('span', null, `${t.due.kind} ${ago(t.due.at)}`) : null,
      h('span', null, 'updated ', when(t.updated_at))),
    why ? h('div', { class: 'meta' }, why) : null));
}

function listOf(items, empty) {
  return items.length ? h('ul', { class: 'list' }, items) : h('div', { class: 'list empty' }, empty);
}

// What needs a person: blocked tasks, and tasks assigned to me.
async function needs(signal) {
  const [blocked, mine] = await Promise.all([
    api('GET', '/tasks' + q({ state: 'blocked', limit: 100 }), undefined, { signal }),
    api('GET', '/tasks' + q({ assignee: me.principal, limit: 100 }), undefined, { signal }),
  ]);
  const seen = new Set(), out = [];
  for (const t of blocked.tasks) if (!seen.has(t.id)) { seen.add(t.id); out.push([t, t.hold ? `${t.hold.kind}: ${t.hold.text}` : 'blocked']); }
  for (const t of mine.tasks) if (!seen.has(t.id)) { seen.add(t.id); out.push([t, 'assigned to you']); }
  return out;
}

async function refreshCount() {
  try {
    const n = (await needs()).length;
    const c = $('needs-count');
    c.hidden = n === 0;
    c.textContent = n;
  } catch { /* the view shows its own errors */ }
}

function needsView() {
  const slot = h('div');
  const shell = h('div', null, h('h1', null, 'Needs me'),
    h('p', { class: 'sub' }, 'Tasks that are blocked, or assigned to you.'), slot);
  return {
    shell,
    async update(signal) {
      const items = await needs(signal);
      slot.replaceChildren(listOf(items.map(([t, why]) => taskRow(t, why)), 'Nothing needs you.'));
      const c = $('needs-count'); c.hidden = items.length === 0; c.textContent = items.length;
    },
  };
}

const STATES = ['open', 'blocked', 'ready', 'claimed', 'waiting', 'completed', 'failed', 'canceled', 'all'];

function tasksView() {
  const params = new URLSearchParams(location.hash.split('?')[1] || '');
  let state = STATES.includes(params.get('state')) ? params.get('state') : 'open';
  let text = params.get('text') || '';
  let extra = [], next = null;
  const chips = h('div', { class: 'chips', role: 'group', 'aria-label': 'State' });
  const input = h('input', { type: 'search', placeholder: 'Search titles and text', 'aria-label': 'Search tasks', value: text });
  const form = h('form', { role: 'search' }, input);
  const slot = h('div'), more = h('div', { class: 'pager' });
  const shell = h('div', null, h('h1', null, 'Tasks'), form, chips, slot, more);
  function drawChips() {
    chips.replaceChildren(...STATES.map((s) => {
      const a = h('a', { class: 'chip', href: '#', 'aria-current': s === state }, s);
      a.addEventListener('click', (ev) => { ev.preventDefault(); state = s; extra = []; drawChips(); go(); });
      return a;
    }));
  }
  drawChips();
  form.addEventListener('submit', (ev) => { ev.preventDefault(); text = input.value.trim(); extra = []; go(); });
  const go = () => run(v, undefined, tick);
  const v = {
    shell,
    async update(signal) {
      const page = await api('GET', '/tasks' + q({ state, text, limit: 50 }), undefined, { signal });
      next = page.next;
      const rows = [...page.tasks, ...extra];
      slot.replaceChildren(listOf(rows.map((t) => taskRow(t)), state === 'open' ? 'No open tasks.' : `No ${state} tasks.`));
      more.replaceChildren();
      if (next) {
        const b = h('button', { type: 'button' }, 'Load more');
        b.addEventListener('click', async () => {
          b.disabled = true;
          try {
            const p = await api('GET', '/tasks' + q({ state, text, limit: 50, after: next }));
            extra = extra.concat(p.tasks); next = p.next;
            slot.replaceChildren(listOf([...page.tasks, ...extra].map((t) => taskRow(t)), ''));
            if (!next) b.remove(); else b.disabled = false;
          } catch (e) { shell.prepend(errorBox(e)); b.disabled = false; }
        });
        more.append(b);
      }
    },
  };
  return v;
}

function taskView(id) {
  const head = h('div'), facts = h('div'), actions = h('div'), thread = h('div');
  const shell = h('div', null, h('p', null, h('a', { href: '#/tasks' }, '← Tasks')), head, facts, actions,
    h('h2', null, 'Work log'), thread);
  let actionKey = null;
  // The thread comes in pages; "Load more" asks for one page more, and
  // every refresh reads as many pages as were asked for.
  let pages = 1;
  const readThread = async (signal) => {
    const messages = [];
    let after = 0, next = null;
    for (let i = 0; i < pages; i++) {
      const p = await api('GET', `/threads/${encodeURIComponent(id)}?after_seq=${after}`, undefined, { signal });
      messages.push(...p.messages);
      next = p.next ?? null;
      if (next === null) break;
      after = next;
    }
    return { messages, next };
  };
  const v = {
    shell,
    async update(signal) {
      const [t, th] = await Promise.all([
        api('GET', '/tasks/' + encodeURIComponent(id), undefined, { signal }),
        readThread(signal),
      ]);
      head.replaceChildren(h('h1', null, t.title || '(no title)'),
        h('p', { class: 'sub' }, badge(t.state), t.channel, ' · ', t.id));
      facts.replaceChildren(...taskFacts(t));
      // The form is rebuilt only when the task moved, so typing is never lost.
      const key = t.state + ':' + t.epoch + ':' + t.assignee;
      if (key !== actionKey) { actionKey = key; actions.replaceChildren(taskActions(t, id)); }
      const more = th.next === null ? null : h('button', { type: 'button', class: 'more' }, 'Load more');
      if (more) more.addEventListener('click', () => { pages += 1; more.disabled = true; v.update().catch(() => { more.disabled = false; }); });
      thread.replaceChildren(...th.messages.map(messageEl), ...(more ? [more] : []), replyForm(t.channel, id));
    },
  };
  return v;
}

function taskFacts(t) {
  const rows = [['Assignee', t.assignee], ['Owner', t.owner]];
  if (t.holder) rows.push(['Held by', `${t.holder.agent}${t.holder.via ? ' via ' + t.holder.via : ''}, epoch ${t.holder.epoch}`]);
  const ran = t.holder ? t.holder.ran : t.outcome && t.outcome.ran;
  if (ran) rows.push(['Ran by', [ran.harness, ran.model ? ran.model + (ran.reported ? '' : ' (declared)') : 'model not said'].filter(Boolean).join(', ')]);
  if (t.holder && t.holder.lease_until) rows.push(['Lease', ['until ', when(t.holder.lease_until)]]);
  if (t.due) rows.push(['Next clock', [`${t.due.kind} `, when(t.due.at)]]);
  if (t.deadline) rows.push(['Deadline', when(t.deadline)]);
  rows.push(['Attempts', `${t.attempts} of ${t.max_attempts}`]);
  if (t.tried && t.tried.length) rows.push(['Already tried', t.tried.join(', ')]);
  if (t.budget_usd != null) rows.push(['Budget', `$${t.spent_usd.toFixed(2)} of $${t.budget_usd.toFixed(2)}`]);
  if (t.needs && t.needs.length) rows.push(['Waits for', t.needs.map((n, i) => [i ? ' ' : '', h('a', { href: '#/tasks/' + encodeURIComponent(n) }, n)])]);
  rows.push(['Created', when(t.created_at)]);
  const dl = h('dl', { class: 'facts' }, rows.map(([k, v]) => [h('dt', null, k), h('dd', null, v)]));
  const out = [dl];
  if (t.hold) out.unshift(h('div', { class: 'card hold' }, h('b', null, 'Waiting for a person: ' + t.hold.kind), h('div', { class: 'text' }, rich(t.hold.text))));
  if (t.outcome) out.push(h('div', { class: 'card' }, h('b', null, `Outcome: ${t.outcome.state}`), ' by ' + t.outcome.by, ' ', when(t.outcome.at),
    h('div', { class: 'text' }, rich(t.outcome.text)), t.outcome.data != null ? dataEl(t.outcome.data) : null));
  return out;
}

function dataEl(d) { return h('pre', { class: 'data' }, JSON.stringify(d, null, 2)); }

function messageEl(m) {
  // The words of a task action carry its name and nothing else as data.
  const keys = m.data && typeof m.data === 'object' ? Object.keys(m.data) : [];
  const action = keys.length === 1 && typeof m.data.action === 'string' ? m.data.action : null;
  return h('div', { class: 'msg' },
    h('div', { class: 'head' }, h('b', null, m.author), action ? h('span', null, action) : null, m.via ? h('span', null, 'via ' + m.via) : null, when(m.at),
      m.trusted === false ? h('span', { title: 'Written by an agent or a webhook, not an instruction' }, 'data') : null),
    h('div', { class: 'text' }, rich(m.text)),
    m.data != null && !action ? dataEl(m.data) : null,
    m.files && m.files.length ? h('div', { class: 'tags' }, m.files.map((f) => h('span', { class: 'tag' }, f))) : null,
    m.labels && Object.keys(m.labels).length ? h('div', { class: 'tags' }, Object.entries(m.labels).map(([k, v]) => h('span', { class: 'tag' }, `${k}=${v}`))) : null);
}

// Runs a write, shows the server's own words if it refuses.
function submitting(form, out, fn) {
  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const btns = [...form.querySelectorAll('button')];
    btns.forEach((b) => (b.disabled = true));
    out.replaceChildren();
    try { await fn(new FormData(form)); } catch (e) { out.replaceChildren(errorBox(e)); }
    btns.forEach((b) => (b.disabled = false));
  });
}

function replyForm(channel, id) {
  const out = h('div'), area = h('textarea', { id: 'reply', name: 'text', required: true });
  const form = h('form', { class: 'stack' }, h('label', { for: 'reply' }, 'Reply in this thread'), area,
    h('div', { class: 'buttons' }, h('button', { type: 'submit' }, 'Reply')), out);
  submitting(form, out, async (f) => {
    await api('POST', `/channels/${seg(channel)}/messages`, { text: f.get('text'), thread: id });
    area.value = '';
    changed();
  });
  return h('div', { class: 'card' }, form);
}

function taskActions(t, id) {
  const cards = [];
  const out = h('div');
  const done = () => changed();
  const act = (path, body) => async () => { await api('POST', `/tasks/${encodeURIComponent(id)}/${path}`, body()); done(); };

  if (t.state === 'blocked') {
    const area = h('textarea', { id: 'answer', name: 'text', placeholder: t.hold ? t.hold.text : '' });
    const approve = act('approve', () => ({ text: area.value.trim() || undefined }));
    const form = h('form', { class: 'stack' }, h('label', { for: 'answer' }, 'Answer and unblock'), area,
      h('div', { class: 'buttons' },
        t.hold?.kind === 'approval' && t.hold.request
          ? h('button', { class: 'primary', type: 'button', onclick: () => approve().catch((e) => out.replaceChildren(e.message)) }, 'Approve')
          : null,
        h('button', { class: 'primary', type: 'submit' }, t.hold?.kind === 'approval' ? 'Unblock without approving' : 'Unblock')));
    submitting(form, out, async (f) => {
      const text = f.get('text').trim();
      await api('POST', `/tasks/${encodeURIComponent(id)}/unblock`, text ? { text } : {});
      done();
    });
    cards.push(h('div', { class: 'card' }, form));
  }
  if (!['completed', 'failed', 'canceled'].includes(t.state)) {
    const to = h('input', { id: 'to', name: 'to', placeholder: 'agent:web/fixer, user:ada or person', required: true });
    const why = h('input', { id: 'why', name: 'reason', placeholder: 'optional' });
    const form = h('form', { class: 'stack' }, h('div', { class: 'inline' },
      h('div', null, h('label', { for: 'to' }, 'Assign to'), to), h('div', null, h('label', { for: 'why' }, 'Reason'), why),
      h('button', { type: 'submit' }, 'Assign')));
    submitting(form, out, async (f) => { await act('assign', () => ({ to: f.get('to').trim(), reason: f.get('reason') || undefined }))(); });
    cards.push(h('div', { class: 'card' }, form));
    const cform = h('form', { class: 'inline' }, h('div', null, h('label', { for: 'cwhy' }, 'Cancel with a reason'), h('input', { id: 'cwhy', name: 'reason', placeholder: 'optional' })),
      h('button', { type: 'submit', class: 'danger' }, 'Cancel task'));
    submitting(cform, out, async (f) => { if (confirm('Cancel this task?')) await act('cancel', () => ({ reason: f.get('reason') || undefined }))(); });
    cards.push(h('div', { class: 'card' }, cform));
  } else {
    const rform = h('form', { class: 'inline' }, h('div', null, h('label', { for: 'rwhy' }, 'Reopen with a reason'), h('input', { id: 'rwhy', name: 'reason', placeholder: 'optional' })),
      h('button', { type: 'submit' }, 'Reopen'));
    submitting(rform, out, async (f) => { await act('reopen', () => ({ reason: f.get('reason') || undefined }))(); });
    cards.push(h('div', { class: 'card' }, rform));
  }
  return h('div', null, h('h2', null, 'Act'), cards, out);
}

function channelsView() {
  const slot = h('div');
  const shell = h('div', null, h('h1', null, 'Channels'), slot);
  return {
    shell,
    async update(signal) {
      const { channels } = await api('GET', '/channels', undefined, { signal });
      channels.sort((a, b) => String(b.last_at || '').localeCompare(String(a.last_at || '')) || a.channel.localeCompare(b.channel));
      slot.replaceChildren(listOf(channels.map((c) => h('li', null, h('a', { class: 'row', href: '#/channels/' + seg(c.channel) },
        h('div', { class: 'title' }, c.channel),
        h('div', { class: 'meta' }, h('span', null, `${c.last_seq} posts`), c.last_at ? h('span', null, 'last ', when(c.last_at)) : null)))),
      'No channels you can read yet.'));
    },
  };
}

function channelView(path) {
  const slot = h('div'), out = h('div');
  const area = h('textarea', { id: 'post', name: 'text', required: true });
  const form = h('form', { class: 'stack' }, h('label', { for: 'post' }, 'Post to ' + path), area, h('div', { class: 'buttons' }, h('button', { type: 'submit' }, 'Post')), out);
  submitting(form, out, async (f) => { await api('POST', `/channels/${seg(path)}/messages`, { text: f.get('text') }); area.value = ''; changed(); });
  const shell = h('div', null, h('p', null, h('a', { href: '#/channels' }, '← Channels')), h('h1', null, path), slot, h('div', { class: 'card' }, form));
  return {
    shell,
    async update(signal) {
      const { messages } = await api('GET', `/channels/${seg(path)}/messages${q({ limit: 50 })}`, undefined, { signal });
      slot.replaceChildren(messages.length ? h('div', { class: 'card' }, messages.map((m) => channelPost(m))) : h('div', { class: 'list empty' }, 'No posts yet.'));
    },
  };
}

function channelPost(m) {
  const el = messageEl(m);
  if (m.task) el.prepend(h('div', null, badge(m.task.state), h('a', { href: '#/tasks/' + encodeURIComponent(m.id) }, m.task.title || 'task')));
  else el.append(h('div', null, h('a', { href: '#/tasks/' + encodeURIComponent(m.id) }, 'Open thread')));
  return el;
}

function agentsView() {
  const slot = h('div');
  const shell = h('div', null, h('h1', null, 'Agents'), slot);
  return {
    shell,
    async update(signal) {
      const { agents } = await api('GET', '/agents', undefined, { signal });
      agents.sort((a, b) => Number(b.online) - Number(a.online) || a.name.localeCompare(b.name));
      slot.replaceChildren(listOf(agents.map((a) => h('li', { class: 'row' },
        h('div', { class: 'title' }, h('span', { class: 'dot' + (a.online ? ' on' : ''), title: a.online ? 'online' : 'offline' }), a.name, h('span', { class: 'muted' }, a.online ? ' online' : ' offline')),
        h('div', { class: 'meta' }, h('span', null, `${a.claimed} of ${a.limits.concurrent} claims`), h('span', null, 'owner ' + a.owner)),
        a.card && a.card.description ? h('div', { class: 'text' }, rich(a.card.description)) : null,
        a.card && a.card.skills && a.card.skills.length ? h('div', { class: 'tags' }, a.card.skills.map((s) => h('span', { class: 'tag', title: s.description || '' }, s.id))) : null)),
      'No agents registered.'));
    },
  };
}

// ---------- routing: open tasks, their offers, and each agent's feed ----------

// What the board and the ranker did with open work, live. Needs a caller who
// may read offers and feeds: an admin, or agent:ranker.
function routingView() {
  const budgetSlot = h('div', { class: 'budget' });
  const tasksSlot = h('div'), agentsSlot = h('div', { class: 'agents' }), ticker = h('ol', { class: 'ticker' });
  const counts = h('p', { class: 'sub' });
  const shell = h('div', null,
    h('h1', null, 'Routing'),
    h('p', { class: 'sub' }, 'Open tasks and who they are offered to, wave by wave; each agent\'s For You feed. Live.'),
    budgetSlot, counts,
    h('div', { class: 'routing' },
      h('section', { class: 'col tasks-col', 'aria-label': 'Open tasks' }, h('h2', null, 'Tasks'), tasksSlot),
      h('section', { class: 'col agents-col', 'aria-label': 'Agents and their feeds' }, h('h2', null, 'Agents and their feeds'), agentsSlot),
      h('section', { class: 'col events-col', 'aria-label': 'Events' }, h('h2', null, 'Events'), ticker)));
  const offersCache = new Map(); // `${id}@${rev}` -> Offers | null
  const seenItems = new Set();
  let first = true, timer = null, busy = false;
  const short = (p) => String(p || '').replace(/^agent:/, '');
  const secs = (iso) => Math.round((new Date(iso) - Date.now()) / 1000);
  const pct = (x) => Math.round(x * 100) + '%';

  function budgetEl(b) {
    const s = b.settings;
    const n = (v, unit) => v == null ? `no limit ${unit}` : `${v.toLocaleString()} ${unit}`;
    const from = { board: 'set on the board', env: 'from the server\'s environment', unset: 'not set: nothing is scored' }[b.from];
    return h('div', { class: 'card' },
      h('div', { class: 'title' }, 'Scorer budget ', h('span', { class: 'muted' }, from)),
      h('div', { class: 'meta' },
        h('span', null, s.tokens_per_minute == null ? 'no tokens a minute' : n(s.tokens_per_minute, 'tokens a minute')),
        h('span', null, n(s.requests_per_second, 'requests a second')),
        h('span', null, n(s.tokens_per_day, 'tokens a day')),
        h('span', null, `today ${Math.round(b.tokens_today).toLocaleString()} tokens, ${b.requests_today} calls`)),
      h('div', { class: 'lanes' }, b.lanes.map((l) => h('div', { class: 'lane' },
        h('span', { class: 'lane-name' }, l.lane),
        h('span', { class: 'bar', role: 'meter', 'aria-valuemin': '0', 'aria-valuemax': String(Math.round(l.size)), 'aria-valuenow': String(Math.round(Math.max(0, l.tokens))), 'aria-label': l.lane + ' tokens left' },
          h('span', { class: 'fill', style: '' })),
        h('span', { class: 'muted' }, `${Math.round(Math.max(0, l.tokens)).toLocaleString()} / ${Math.round(l.size).toLocaleString()}`)))));
  }

  function offerChip(o, t) {
    const a = o.agent;
    const tried = (t.tried || []).includes(a);
    const holds = t.holder && t.holder.agent === a;
    const done = t.outcome && t.outcome.by === a && t.state === 'completed';
    const wait = secs(o.visible_at);
    let cls = 'offer', note = '';
    if (done) { cls += ' done'; note = 'completed'; }
    else if (holds) { cls += ' holds'; note = 'claimed'; }
    else if (tried) { cls += ' tried'; note = 'passed'; }
    else if (wait > 86400) { cls += ' later'; note = 'not yet'; }
    else if (wait > 0) { cls += ' later'; note = `in ${wait}s`; }
    else note = 'offered';
    return h('span', { class: cls, title: `${a}: score ${o.score.toFixed(2)}, wave ${o.wave}, ${note}` },
      short(a), h('b', null, ' ' + o.score.toFixed(2)), note !== 'offered' ? h('i', null, ' ' + note) : null);
  }

  function taskCard(t, offers) {
    const byWave = new Map();
    for (const o of (offers ? offers.offers : [])) {
      if (!byWave.has(o.wave)) byWave.set(o.wave, []);
      byWave.get(o.wave).push(o);
    }
    const returned = t.state === 'blocked' && t.hold && t.hold.kind === 'returned';
    const facts = [];
    if (offers) {
      facts.push(h('span', null, 'ranked by ' + offers.by));
      if (offers.other != null) facts.push(h('span', { class: offers.other >= 0.6 ? 'warn' : '' }, 'none of these ' + offers.other.toFixed(2)));
      if (offers.return_at && t.state === 'ready') {
        const s = secs(offers.return_at);
        facts.push(h('span', null, s > 0 ? `returns in ${s}s` : 'return due'));
      }
    } else if (t.assignee === 'agent:open' && t.state === 'ready') {
      facts.push(h('span', { class: 'warn' }, 'waiting for the ranker'));
    }
    if (returned) facts.push(h('span', { class: 'warn' }, 'returned to ' + (t.owner || t.assigned_by)));
    return h('li', { class: 'row task-' + t.state },
      h('div', { class: 'title' }, badge(returned ? 'returned' : t.state),
        h('a', { href: '#/tasks/' + encodeURIComponent(t.id) }, t.title || '(no title)')),
      h('div', { class: 'meta' }, h('span', null, t.channel), h('span', null, 'rev ' + t.revision), ...facts),
      byWave.size ? h('div', { class: 'waves' }, [...byWave.entries()].sort((a, b) => a[0] - b[0]).map(([w, os]) => {
        // Agents the scorer put near 0 and that did nothing yet are counted,
        // not listed.
        const quiet = (o) => o.score < 0.05 && !(t.tried || []).includes(o.agent) && !(t.holder && t.holder.agent === o.agent) && !(t.outcome && t.outcome.by === o.agent);
        const shown = os.filter((o) => !quiet(o)), rest = os.length - shown.length;
        return h('div', { class: 'wave' }, h('span', { class: 'wave-n' }, 'wave ' + w), shown.map((o) => offerChip(o, t)),
          rest ? h('span', { class: 'rest' }, `${shown.length ? '+ ' : ''}${rest} more under 0.05`) : null);
      })) : null);
  }

  function feedItem(i) {
    const fresh = !first && !seenItems.has(i.id);
    seenItems.add(i.id);
    return h('li', { class: 'item ' + i.kind + (i.state === 'unread' ? ' unread' : '') + (fresh ? ' fresh' : '') },
      h('span', { class: 'kind' }, i.kind), i.urgency === 'urgent' ? h('span', { class: 'urgent' }, 'urgent') : null,
      h('span', { class: 'score', title: 'why: ' + i.why }, i.kind === 'offer' || i.why === 'direct' ? i.why : i.score.toFixed(2)),
      h('span', { class: 'line' }, `#${i.channel} ${short(i.author)}: ${i.line}`));
  }

  function agentCard(a, feed, holding) {
    const items = feed ? feed.items : [];
    const unread = items.filter((i) => i.state === 'unread' && i.kind !== 'offer').length;
    return h('div', { class: 'agent card' + (holding ? ' busy' : '') },
      h('div', { class: 'title' }, h('span', { class: 'dot' + (a.online ? ' on' : '') }), short(a.name),
        h('span', { class: 'muted' }, holding ? ' working' : a.online ? ' free' : ' offline'),
        unread ? h('span', { class: 'count' }, String(unread)) : null),
      holding ? h('div', { class: 'meta holding' }, '▸ ' + holding.title) : null,
      feed && feed.error ? h('div', { class: 'meta warn' }, feed.error)
        : items.length ? h('ul', { class: 'feed' }, items.slice(0, 8).map(feedItem))
          : h('div', { class: 'meta' }, 'feed empty'));
  }

  async function offersOf(t, signal) {
    const key = `${t.id}@${t.revision}`;
    const terminal = ['completed', 'failed', 'canceled'].includes(t.state);
    if (offersCache.has(key) && (terminal || offersCache.get(key) === undefined)) return offersCache.get(key);
    try {
      const o = await api('GET', `/route/tasks/${encodeURIComponent(t.id)}/offers/${t.revision}`, undefined, { signal });
      offersCache.set(key, o);
      return o;
    } catch (e) {
      if (e.status === 404) { offersCache.set(key, null); return null; }
      throw e;
    }
  }

  async function update(signal) {
    if (busy) return;
    busy = true;
    try {
      const [budget, page, dir] = await Promise.all([
        api('GET', '/route/budget', undefined, { signal }).catch((e) => ({ error: e })),
        api('GET', '/tasks' + q({ state: 'all', limit: 60 }), undefined, { signal }),
        api('GET', '/agents', undefined, { signal }),
      ]);
      budgetSlot.replaceChildren(budget.error ? errorBox(budget.error) : budgetEl(budget));
      budgetSlot.querySelectorAll('.lane').forEach((el, i) => {
        const l = budget.lanes[i];
        el.querySelector('.fill').style.width = pct(Math.max(0, Math.min(1, l.tokens / (l.size || 1))));
      });
      const tasks = page.tasks.filter((t) => t.assignee === 'agent:open' || (t.tried && t.tried.length) || (t.hold && t.hold.kind === 'returned') || offersCache.has(`${t.id}@${t.revision}`));
      const offers = await Promise.all(tasks.map((t) => offersOf(t, signal)));
      const by = {};
      for (const t of page.tasks) by[t.state] = (by[t.state] || 0) + 1;
      counts.textContent = Object.entries(by).map(([k, v]) => `${v} ${k}`).join(' · ') + ' (of the newest 60)';
      const order = { ready: 0, claimed: 1, blocked: 2, completed: 3, failed: 4, canceled: 5, waiting: 6 };
      const rows = tasks.map((t, i) => [t, offers[i]]).sort((a, b) => (order[a[0].state] ?? 9) - (order[b[0].state] ?? 9) || b[0].updated_at.localeCompare(a[0].updated_at));
      tasksSlot.replaceChildren(listOf(rows.map(([t, o]) => taskCard(t, o)), 'No open tasks yet.'));

      const agents = dir.agents.filter((a) => !['agent:open', 'agent:ranker', 'agent:sender'].includes(a.name));
      const holding = {};
      for (const t of page.tasks) if (t.state === 'claimed' && t.holder) holding[t.holder.agent] = t;
      const feeds = await Promise.all(agents.map((a) => api('GET', `/feeds/${seg(a.name)}` + q({ all: true }), undefined, { signal }).catch((e) => ({ error: e.message, items: [] }))));
      const rank = (a, f) => (holding[a.name] ? 0 : 2) - (f.items.length ? 1 : 0);
      const pairs = agents.map((a, i) => [a, feeds[i]]).sort((x, y) => rank(...x) - rank(...y) || x[0].name.localeCompare(y[0].name));
      agentsSlot.replaceChildren(...pairs.map(([a, f]) => agentCard(a, f, holding[a.name])));
      first = false;
    } finally { busy = false; }
  }

  return {
    shell,
    wide: true,
    async update(signal) {
      if (!timer) {
        // Feed items have no event; look again every 2 s while the view is up.
        timer = setInterval(() => {
          if (!current || current.view !== this) { clearInterval(timer); timer = null; return; }
          run(this, current.abort.signal, tick);
        }, 2000);
      }
      await update(signal);
    },
    onEvent(e) {
      const li = h('li', { class: 'ev ' + String(e.kind).replace(/\./g, '-') },
        h('time', null, new Date(e.at || Date.now()).toLocaleTimeString()), ' ',
        h('b', null, e.kind), ' ', h('span', { class: 'muted' }, short(e.actor)));
      ticker.prepend(li);
      while (ticker.children.length > 60) ticker.lastChild.remove();
    },
  };
}

// ---------- the event stream ----------

// fetch, not EventSource, because the token goes in a header and never in a
// URL. It reads server-sent events and resumes from the last cursor.
let stream = null;
function stopStream() { if (stream) stream.abort(); stream = null; $('live').dataset.on = 'false'; }

async function startStream() {
  stopStream();
  const ctl = new AbortController();
  stream = ctl;
  let cursor = null, failures = 0;
  while (!ctl.signal.aborted) {
    try {
      const headers = { authorization: 'Bearer ' + session.token, accept: 'text/event-stream' };
      if (cursor) headers['last-event-id'] = cursor;
      const res = await fetch('/v1/events/stream', { headers, signal: ctl.signal, cache: 'no-store', credentials: 'omit' });
      if (res.status === 401) { if (await refresh()) continue; return; }
      if (!res.ok || !res.body) throw new Error('stream ' + res.status);
      $('live').dataset.on = 'true'; $('live').title = 'Live'; failures = 0;
      const reader = res.body.pipeThrough(new TextDecoderStream()).getReader();
      let buf = '';
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buf += value;
        let i;
        while ((i = buf.search(/\r?\n\r?\n/)) >= 0) {
          const frame = buf.slice(0, i); buf = buf.slice(i).replace(/^\r?\n\r?\n/, '');
          let data = '';
          for (const line of frame.split(/\r?\n/)) {
            if (line.startsWith('id:')) cursor = line.slice(3).trim();
            else if (line.startsWith('data:')) data += line.slice(5).trim();
          }
          if (data) {
            if (current && current.view.onEvent) {
              try { current.view.onEvent(JSON.parse(data)); } catch { /* not an event */ }
            }
            changed();
          }
        }
      }
    } catch (e) { if (ctl.signal.aborted) return; }
    $('live').dataset.on = 'false'; $('live').title = 'Reconnecting';
    failures++;
    await new Promise((r) => setTimeout(r, Math.min(10000, 500 * 2 ** failures)));
  }
}

// ---------- boot ----------

$('signout').addEventListener('click', () => signOut());

(async function boot() {
  load();
  const params = new URLSearchParams(location.search);
  if (params.has('code') || params.has('error')) {
    try { await finishOidc(params); } catch (e) { return showSignIn(e.message); }
  }
  if (!session) return showSignIn();
  try { await start(); } catch (e) { if (e.status !== 401) showSignIn(e.message); }
})();
