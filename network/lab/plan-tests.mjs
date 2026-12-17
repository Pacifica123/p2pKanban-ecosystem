import assert from 'node:assert/strict';
import { plans, totals, armOrder, attempts, estimate, historyKey } from './plans.mjs';
for (const [id, count] of Object.entries({ smoke: 24, main: 72, full: 264 })) {
  const plan = plans[id];
  assert.equal(totals([], plan).planned, count);
  assert.deepEqual(new Set(plan.map((r) => r.params.mode)), new Set(['clear', 'hold', 'closed', 'deny']));
  const runs = [];
  for (const { params: p } of plan) {
    assert.ok(estimate(p) > 0 && Number.isFinite(estimate(p)));
    const rows = [],
      orders = [];
    for (let block = 0; block <= p.blocks; block++) {
      const order = armOrder(p, block);
      assert.equal([...order].sort().join(''), 'ABC');
      if (block) orders.push(order);
      for (const arm of order) rows.push({ block, arm, ok: true });
    }
    assert.equal(rows.length, attempts(p));
    assert.equal(new Set(orders).size, p.blocks);
    for (let i = 0; i < 3; i++)
      if (p.blocks >= 3)
        for (const arm of 'ABC') assert.equal(orders.filter((x) => x[i] === arm).length, p.blocks / 3);
    runs.push({ status: 'complete', rows, interrupted: [], summary: { ba: { n: p.blocks } } });
  }
  const t = totals(runs, plan);
  assert.equal(t.planned, t.finished);
  assert.equal(t.warmup, plan.length * 3);
  assert.equal(t.measured, 3 * t.full_triples);
  assert.equal(t.failed, 0);
  runs[0].rows[0] = { block: 0, ok: false, error: 'cold history 1 / 100' };
  runs[0].rows[3] = { block: 1, ok: false, error: 'timeout' };
  runs[0].interrupted.push({ interrupted_by: 'hidden' });
  const bad = totals(runs, plan);
  assert.deepEqual(
    [bad.failed, bad.measured_failed, bad.timeouts, bad.cold_incomplete, bad.interrupted],
    [2, 1, 1, 1, 1],
  );
  assert.equal(bad.finished, count);
}
assert.equal(totals([], plans.boundary).planned, 12);
assert.deepEqual(
  plans.boundary.map((p) => p.params.delivery),
  ['page', 'stream'],
);
assert.deepEqual({ ...plans.boundary[0].params, delivery: 'stream' }, plans.boundary[1].params);
const main = plans.main.map((x) => x.params);
assert.equal(historyKey(main[0]), historyKey(main[1]));
const ra = plans.full.map((x) => x.params);
const design = ra.slice(0, 8).map((p) => [p.n, p.pad, p.rate, p.jitter]);
assert.equal(new Set(design.map((x) => JSON.stringify(x))).size, 8);
for (let i = 0; i < 4; i++)
  for (let j = i + 1; j < 4; j++) {
    const pairs = design.map((r) => r[i] + '_' + r[j]);
    assert.equal(new Set(pairs).size, 4);
    assert.ok(pairs.every((x) => pairs.filter((y) => x === y).length === 2));
  }
assert.deepEqual(
  ra.slice(0, 12).map((p) => [p.n, p.pad, p.rate, p.jitter, p.blocks, p.seed, p.mode, p.hold].join(';')),
  [
    '100;128;5;0;6;91;clear;1200',
    '100;128;100;100;6;91;clear;1200',
    '100;4095;5;100;6;91;clear;1200',
    '100;4095;100;0;6;91;clear;1200',
    '1251;128;5;100;6;91;clear;1200',
    '1251;128;100;0;6;91;clear;1200',
    '1251;4095;5;0;6;91;clear;1200',
    '1251;4095;100;100;6;91;clear;1200',
    '1251;4095;27;20;6;91;clear;1200',
    '1251;4095;27;20;6;91;hold;1200',
    '1251;4095;27;20;6;91;hold;5000',
    '1251;4095;27;20;6;173;clear;1200',
  ],
);
assert.equal(historyKey(ra[8]), historyKey(ra[10]));
assert.notEqual(historyKey(ra[8]), historyKey(ra[11]));
console.log('Plans OK · 24 / 72 / 264 · RA 12 / 12 · failures and interruptions separated');
