const q = (s) => document.querySelector(s);
const signal = { rx: [] };
let engine;
window.Worker = class extends Worker {
  constructor(...args) {
    super(...args);
    engine = this;
    this.addEventListener('message', (e) => {
      const { lab, value, moved } = e.data;
      if (!lab) return;
      if (lab === 'db') parent.postMessage({ shell: true, db: value }, location.origin);
      e.stopImmediatePropagation();
      if (lab === 'rx') signal.rx.push({ moved, t: performance.now() });
      else signal[lab] = value ?? performance.now();
    });
  }
};
const until = async (test, stage) => {
  const deadline = performance.now() + 12000;
  while (performance.now() < deadline) {
    const v = test();
    if (v) return v;
    await new Promise((r) => setTimeout(r, 12));
  }
  throw Error('L6 · ' + stage);
};
const tell = (data) => parent.postMessage({ shell: true, ...data }, location.origin);
async function drive() {
  await until(() => signal.invite && q('.tile'), 'старт');
  q('#ring').click();
  const invite = await until(() => q('#invite'), 'приглашение');
  invite.value = signal.invite;
  q('[data-a=join]').click();
  const board = await until(
    () => [...document.querySelectorAll('[data-a=open]')].find((x) => x.textContent.includes('Общая доска')),
    'кольцо',
  );
  board.click();
  await until(
    () => q('#state').textContent.includes('Сверено') && q('.tile')?.textContent.includes('От узла'),
    'восстановление',
  );
  const trials = [];
  for (const hold of [0, 1200]) {
    if (hold) {
      engine.postMessage({ lab: 'arm' });
      await until(() => signal.armed, 'таймер');
      q('#sync').click();
      await until(() => signal.wait, 'чтение');
    }
    q('.tile').click();
    const col = await until(() => q('dialog[open] #column'), 'редактор');
    const target = hold ? 0 : 1;
    col.selectedIndex = target;
    const offset = signal.rx.length;
    q('#card').addEventListener('submit', (e) => e.preventDefault(), { once: true });
    const start = performance.now();
    q('#card').requestSubmit();
    await until(
      () => !q('dialog').open && document.querySelectorAll('.stack')[target]?.querySelector('.tile'),
      'отрисовка',
    );
    const dom = Math.round(performance.now() - start);
    await until(() => signal.rx.length >= offset + 2 && !q('#sync').disabled, 'два реле');
    const batch = signal.rx.slice(offset);
    if (!batch.every((v) => v.moved === !hold) || (hold && !signal.eose))
      throw Error('L6 · состояние получателя');
    trials.push({
      hold_ms: hold,
      dom_ms: dom,
      first_rx_ms: Math.round(batch[0].t - start),
      eose_ms: hold ? Math.round(signal.eose - start) : null,
      before_eose: hold ? batch[0].t < signal.eose : null,
      applied: true,
    });
  }
  tell({ trials });
}
window.addEventListener('DOMContentLoaded', () => drive().catch((e) => tell({ error: e.message })));
