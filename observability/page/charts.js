// Small SVG charts: lines or columns over time, with a crosshair that also
// follows the arrow keys, and a table of the same numbers. Names and values
// are put in with textContent only.

const W = 600, H = 190, L = 44, R = 10, T = 12, B = 24;
const NS = 'http://www.w3.org/2000/svg';

export const el = (tag, attrs = {}, ...kids) => {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs ?? {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith('on')) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v === true ? '' : v);
  }
  n.append(...kids.flat(Infinity).filter((k) => k !== null && k !== undefined && k !== false));
  return n;
};
const svg = (tag, attrs, text) => {
  const n = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
  if (text !== undefined) n.textContent = text;
  return n;
};

/** Round axis steps, at most four, from 1, 2 and 5. */
function ticks(max, whole) {
  if (!(max > 0)) max = whole ? 4 : 1;
  const raw = max / 4;
  const p = 10 ** Math.floor(Math.log10(raw));
  let step = [1, 2, 5, 10].map((k) => k * p).find((s) => s >= raw);
  if (whole) step = Math.max(1, Math.ceil(step));
  const out = [];
  for (let v = 0; v < max + step * 0.999; v += step) out.push(v);
  return out;
}

const clock = (t) => new Date(t).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

/**
 * series: [{ name, value: (bin) => number | null }], at most three.
 * Draws into `box`, replacing what is there but keeping an open table open.
 */
export function chart(box, { title, about, bins, series, format = String, whole = true, columns = false }) {
  const opened = box.querySelector('details')?.open ?? false;
  const scrolled = box.querySelector('.scroll')?.scrollTop ?? 0;
  const values = series.map((s) => bins.map(s.value));
  const scale = ticks(Math.max(0, ...values.flat().filter((v) => v !== null)), whole);
  const top = scale.at(-1);
  const slot = (W - L - R) / bins.length;
  const x = (i) => L + slot * (i + 0.5);
  const y = (v) => T + (H - T - B) * (1 - v / top);

  const s = svg('svg', { viewBox: `0 0 ${W} ${H}`, role: 'img', tabindex: 0, 'aria-label': `${title}. ${about} Arrow keys read it; a table follows.` });
  for (const v of scale) {
    s.append(svg('line', { class: v ? 'grid' : 'base', x1: L, x2: W - R, y1: y(v), y2: y(v) }));
    s.append(svg('text', { class: 'tick', x: L - 8, y: y(v) + 4, 'text-anchor': 'end' }, format(v)));
  }
  const every = Math.ceil(bins.length / 6);
  bins.forEach((b, i) => {
    if (i % every === 0) s.append(svg('text', { class: 'tick', x: x(i), y: H - 6, 'text-anchor': 'middle' }, clock(b.t)));
  });

  const cross = svg('line', { class: 'cross', y1: T, y2: H - B, visibility: 'hidden' });
  s.append(cross);
  const bars = [];
  if (columns) {
    const w = Math.max(1, Math.min(24, slot - 2));
    values[0].forEach((v, i) => {
      if (!v) return;
      const h = H - B - y(v), r = Math.min(4, w / 2, h);
      bars[i] = svg('path', { class: 'b1', d: `M${x(i) - w / 2},${H - B}v${r - h}q0,${-r} ${r},${-r}h${w - 2 * r}q${r},0 ${r},${r}v${h - r}z` });
      s.append(bars[i]);
    });
  } else {
    values.forEach((vs, k) => {
      let d = '', pen = false;
      vs.forEach((v, i) => {
        if (v === null) return (pen = false);
        d += `${pen ? 'L' : 'M'}${x(i).toFixed(1)},${y(v).toFixed(1)}`;
        // A point between two gaps would be invisible as a line.
        if (!pen && (vs[i + 1] ?? null) === null) s.append(svg('circle', { class: `p${k + 1}`, cx: x(i), cy: y(v), r: 4 }));
        pen = true;
      });
      s.append(svg('path', { class: `l${k + 1}`, d }));
    });
  }
  const dots = columns ? [] : series.map((_, k) => svg('circle', { class: `p${k + 1}`, r: 5, visibility: 'hidden' }));
  s.append(...dots);

  const tip = el('div', { class: 'tip', hidden: true });
  let at = -1;
  const show = (i) => {
    if (at >= 0) bars[at]?.classList.remove('on');
    at = i;
    tip.hidden = i < 0;
    cross.setAttribute('visibility', i < 0 || columns ? 'hidden' : 'visible');
    dots.forEach((d, k) => {
      const v = i < 0 ? null : values[k][i];
      d.setAttribute('visibility', v === null ? 'hidden' : 'visible');
      if (v !== null) { d.setAttribute('cx', x(i)); d.setAttribute('cy', y(v)); }
    });
    if (i < 0) return;
    bars[i]?.classList.add('on');
    cross.setAttribute('x1', x(i));
    cross.setAttribute('x2', x(i));
    tip.replaceChildren(el('span', {}, clock(bins[i].t)), ...series.map((q, k) => el('div', {},
      series.length > 1 && el('i', { class: `key k${k + 1}` }),
      el('strong', {}, values[k][i] === null ? 'none' : format(values[k][i])), ' ', el('span', {}, q.name))));
    const px = (x(i) / W) * s.clientWidth;
    tip.style.top = `${s.offsetTop ?? 60}px`;
    tip.style.left = `${Math.max(8, px > s.clientWidth / 2 ? px - tip.offsetWidth - 2 : px + 26)}px`;
  };
  s.addEventListener('pointermove', (e) => {
    const r = s.getBoundingClientRect();
    const i = Math.floor((((e.clientX - r.left) / r.width) * W - L) / slot);
    show(Math.max(0, Math.min(bins.length - 1, i)));
  });
  s.addEventListener('pointerleave', () => show(-1));
  s.addEventListener('blur', () => show(-1));
  s.addEventListener('keydown', (e) => {
    const d = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (!d) return;
    e.preventDefault();
    show(Math.max(0, Math.min(bins.length - 1, at < 0 ? bins.length - 1 : at + d)));
  });

  const table = el('div', { class: 'scroll' }, el('table', {},
    el('thead', {}, el('tr', {}, el('th', { scope: 'col' }, 'From'), series.map((q) => el('th', { scope: 'col' }, q.name)))),
    el('tbody', {}, bins.map((b, i) => el('tr', {}, el('td', {}, clock(b.t)), values.map((v) => el('td', {}, v[i] === null ? '' : format(v[i]))))).reverse())));
  box.replaceChildren(
    el('h2', {}, title), el('p', {}, `${about} The last is still filling.`),
    ...(series.length > 1 ? [el('ul', { class: 'legend' }, series.map((q, k) => el('li', {}, el('i', { class: `key k${k + 1}` }), q.name)))] : []),
    s, tip, el('details', { open: opened }, el('summary', {}, 'Table'), table));
  table.scrollTop = scrolled;
  return { busy: () => at >= 0 || box.contains(document.activeElement) };
}
