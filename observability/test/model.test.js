import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Model, quantile } from '../src/model.js';

const T0 = Date.parse('2026-01-01T00:00:00Z');
let n = 0;
const event = (kind, subject, s, data = {}, actor = 'agent:a') => ({ cursor: `1-${++n}`, id: `evt_${n}`, channel: 'web', kind, subject, actor, via: 'runner:r', at: new Date(T0 + s * 1000).toISOString(), data });

test('a task is counted in the state it is in, and timed from ready to claimed to done', () => {
  const m = new Model();
  m.apply(event('task.created', 'msg_1', 0, { state: 'ready', epoch: 0 }));
  m.apply(event('task.created', 'msg_2', 1, { state: 'waiting', epoch: 0 }));
  assert.deepEqual(m.open, { waiting: 1, ready: 1, claimed: 0, blocked: 0 });
  m.apply(event('task.claimed', 'msg_1', 4, { state: 'claimed', epoch: 1 }));
  assert.equal(m.tasks.get('msg_1').holder.agent, 'agent:a');
  m.apply(event('task.completed', 'msg_1', 14, { state: 'completed', epoch: 1 }));
  m.apply(event('task.ready', 'msg_2', 14, { state: 'ready', epoch: 0 }));
  assert.deepEqual(m.open, { waiting: 0, ready: 1, claimed: 0, blocked: 0 });
  assert.deepEqual([m.pickups, m.runs].map((l) => l.map((s) => s.ms)), [[4000], [10_000]]);
  assert.equal(m.tasks.get('msg_1').holder, null);
});

test('a task that goes back is timed again from when it was ready again', () => {
  const m = new Model();
  m.apply(event('task.created', 'msg_1', 0, { state: 'ready' }));
  m.apply(event('task.claimed', 'msg_1', 10, { state: 'claimed', epoch: 1 }));
  m.apply(event('task.released', 'msg_1', 20, { state: 'ready', epoch: 1 }));
  m.apply(event('task.assigned', 'msg_1', 25, { state: 'ready', epoch: 1 }));
  m.apply(event('task.claimed', 'msg_1', 27, { state: 'claimed', epoch: 2 }));
  assert.deepEqual(m.pickups.map((s) => s.ms), [10_000, 7000]);
  assert.equal(m.runs.length, 0);
});

test('each attempt counts for what it really ran on', () => {
  const m = new Model();
  const declared = { harness: 'h', model: 'big', reported: false };
  const real = { harness: 'h', model: 'small', reported: true };
  m.apply(event('task.created', 'msg_1', 0, { state: 'ready', assignee: 'agent:a' }));
  m.apply(event('task.claimed', 'msg_1', 1, { state: 'claimed', epoch: 1, assignee: 'agent:a', ran: declared }));
  m.apply(event('task.running', 'msg_1', 2, { state: 'claimed', epoch: 1, assignee: 'agent:a', ran: real }));
  assert.deepEqual([m.tasks.get('msg_1').ran, m.ran.get('agent:a')], [real, real]);
  m.apply(event('task.expired', 'msg_1', 5, { state: 'ready', epoch: 1 }));
  m.apply(event('task.claimed', 'msg_1', 6, { state: 'claimed', epoch: 2, ran: declared }));
  m.apply(event('task.completed', 'msg_1', 16, { state: 'completed', epoch: 2 }));
  m.apply(event('task.created', 'msg_2', 20, { state: 'ready' }));
  m.apply(event('task.claimed', 'msg_2', 21, { state: 'claimed', epoch: 1 }));
  assert.equal(m.tasks.get('msg_2').ran, null);
  m.apply(event('task.blocked', 'msg_2', 22, { state: 'blocked', epoch: 1 }));
  const row = (r) => [r.model, r.reported, r.completed, r.failed, r.other, r.run];
  assert.deepEqual(m.models(T0 + 30_000, 1).map(row).sort(), [[null, false, 0, 0, 1, null], ['big', false, 1, 0, 0, 10_000], ['small', true, 0, 1, 0, null]].sort());
  assert.deepEqual(m.models(T0 + 2 * 3_600_000, 1), []);
  assert.deepEqual(m.pickups.length, 3);
});

test('an event that comes twice counts once', () => {
  const m = new Model();
  const e = event('message.posted', 'msg_1', 0);
  assert.equal(m.apply(e), true);
  assert.equal(m.apply(e), false);
  assert.equal(m.kinds.get('message.posted'), 1);
});

test('trends carry the open tasks over minutes in which nothing happened', () => {
  const m = new Model();
  m.apply(event('task.created', 'msg_1', 0, { state: 'ready' }));
  m.apply(event('task.claimed', 'msg_1', 600, { state: 'claimed', epoch: 1 }));
  const { bins } = m.trends(T0 + 900_000, 1);
  const at = (min) => bins.find((b) => b.t === T0 + min * 60_000);
  assert.equal(bins.length, 60);
  assert.deepEqual([at(-1).open.ready, at(5).open.ready, at(10).open.ready, at(15).open.claimed], [0, 1, 0, 1]);
  assert.deepEqual([at(0).created, at(5).created, at(10).pickup.p50, at(5).pickup.p50], [1, 0, 600_000, null]);
});

test('an answer from before the newest claim changes nothing about it', () => {
  const m = new Model();
  m.apply(event('task.created', 'msg_1', 0, { state: 'ready' }));
  m.apply(event('task.claimed', 'msg_1', 1, { state: 'claimed', epoch: 2 }));
  m.detail({ id: 'msg_1', title: 'fix it', state: 'claimed', epoch: 1, attempts: 1, max_attempts: 3, holder: { lease_until: 'old' } });
  assert.equal(m.tasks.get('msg_1').title, 'fix it');
  assert.equal(m.tasks.get('msg_1').lease, undefined);
});

test('memory is bounded, and open tasks are never forgotten', () => {
  const m = new Model();
  m.apply(event('task.created', 'msg_open', 0, { state: 'blocked' }));
  for (let i = 0; i < 6000; i++) {
    m.apply(event('task.created', `msg_${i}`, i, { state: 'ready' }));
    m.apply(event('task.canceled', `msg_${i}`, i, { state: 'canceled' }));
  }
  assert.equal(m.events.length, 5000);
  assert.equal(m.tasks.size, 5001);
  assert.equal(m.tasks.get('msg_open').state, 'blocked');
  assert.deepEqual(m.open, { waiting: 0, ready: 0, claimed: 0, blocked: 1 });
  assert.equal(m.kinds.get('task.created'), 6001);
});

test('prometheus buckets add up', () => {
  const m = new Model();
  m.apply(event('task.created', 'msg_1', 0, { state: 'ready' }));
  m.apply(event('task.claimed', 'msg_1', 3, { state: 'claimed', epoch: 1 }));
  const text = m.prometheus({ ready: true, following: true, delay_ms: 5 }, [{ online: true }]);
  assert.match(text, /pickup_seconds_bucket\{le="1"\} 0\n.*le="5"\} 1\n/);
  assert.match(text, /pickup_seconds_bucket\{le="\+Inf"\} 1\n.*_sum 3\n.*_count 1\n/);
  assert.match(text, /stafet_tasks_open\{state="claimed"\} 1/);
});

test('quantiles are of the values there are', () => {
  assert.equal(quantile([], 0.5), null);
  assert.deepEqual([quantile([3, 1, 2], 0.5), quantile([3, 1, 2], 0.95)], [2, 3]);
});
