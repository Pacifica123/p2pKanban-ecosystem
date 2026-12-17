const profile = (name, n, pad, rate, jitter, blocks, mode = 'clear', hold = 1200, seed = 91) => ({
  name,
  params: { n, pad, rate, jitter, blocks, seed, mode, hold },
});
const ra = [
  [100, 128, 5, 0],
  [100, 128, 100, 100],
  [100, 4095, 5, 100],
  [100, 4095, 100, 0],
  [1251, 128, 5, 100],
  [1251, 128, 100, 0],
  [1251, 4095, 5, 0],
  [1251, 4095, 100, 100],
  [1251, 4095, 27, 20],
  [1251, 4095, 27, 20],
  [1251, 4095, 27, 20],
  [1251, 4095, 27, 20],
].map((args, i) =>
  profile(
    'RA ' + (i + 1),
    ...args,
    6,
    i === 9 || i === 10 ? 'hold' : 'clear',
    i === 10 ? 5000 : 1200,
    i === 11 ? 173 : 91,
  ),
);
const faults = [
  profile('Закрытие подписки', 0, 128, 100, 0, 1, 'closed'),
  profile('Два отказа', 100, 128, 100, 0, 1, 'deny'),
];
export const plans = {
  boundary: ['page', 'stream'].map((delivery) => ({
    name: 'RA 7 · ' + (delivery === 'page' ? 'пачка' : 'поток'),
    params: { ...ra[6].params, blocks: 1, delivery },
  })),
  main: [
    profile('Контроль', 100, 256, 50, 15, 3, 'clear', 1200, 87),
    profile('Пауза EOSE', 100, 256, 50, 15, 3, 'hold', 1200, 87),
    profile('Граница страницы', 250, 1024, 27, 20, 3),
    profile('Медленный канал', 100, 4095, 5, 100, 1),
    ...faults,
    profile('Длинная история', 1251, 256, 50, 15, 3, 'clear', 1200, 87),
    profile('Большие записи', 1251, 4095, 27, 20, 1),
  ],
  full: [...ra, ...faults],
  smoke: [
    profile('Контроль', 0, 128, 100, 0, 1),
    profile('Пауза EOSE', 0, 128, 100, 0, 1, 'hold'),
    ...faults,
  ],
};
export const attempts = (p) => 3 * (p.blocks + 1);
export const armOrder = (p, b) => ['ACB', 'CBA', 'BAC', 'BCA', 'CAB', 'ABC'][(b + 5 + 3 * (p.seed % 2)) % 6];
export const historyKey = (p) => [p.seed, p.n, p.pad].join('/');
export function estimate(p) {
  const wire = 1650 + 1.34 * p.pad;
  const delivery = (3 * (p.n + Math.min(p.n, 250)) * wire * 8) / (p.rate * 1e6);
  const extra = { clear: 0, hold: p.hold / 1000, closed: 16 / 3, deny: 0.6 }[p.mode];
  return (
    (0.44 + delivery + extra + p.n * 0.003 + (Math.ceil(p.n / 250) * p.jitter) / 1000) * attempts(p) +
    0.002 * p.n
  );
}
export function totals(runs, plan) {
  const rows = runs.flatMap((r) => r.rows);
  const measured = rows.filter((r) => r.block > 0);
  const failures = rows.filter((r) => !r.ok);
  return {
    profiles: plan.length,
    completed: runs.filter((r) => r.status === 'complete').length,
    planned: plan.reduce((s, x) => s + attempts(x.params), 0),
    finished: rows.length,
    warmup: rows.length - measured.length,
    measured: measured.length,
    failed: failures.length,
    measured_failed: measured.filter((r) => !r.ok).length,
    timeouts: failures.filter((r) => r.error === 'timeout').length,
    interrupted: runs.reduce((n, r) => n + r.interrupted.length, 0),
    full_triples: runs.reduce((n, r) => n + (r.summary?.ba?.n || 0), 0),
    cold_incomplete: failures.filter((r) => r.error?.startsWith('cold history')).length,
    errors: [...new Set(failures.map((r) => r.error))].map((error) => ({
      error,
      count: failures.filter((r) => r.error === error).length,
    })),
  };
}
