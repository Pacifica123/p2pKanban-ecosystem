import { run } from './core';
function need(v: unknown) {
  if (!v) throw Error('Данные изменились. Закройте карточку и откройте снова.');
}
let ready = false;
if (!navigator.locks) postMessage({ fatal: 'Для работы нужен браузер с Web Locks.' });
else
  navigator.locks.request('p2pk-device', { ifAvailable: true }, async (lock) => {
    if (!lock) {
      postMessage({
        fatal: 'Доска уже открыта. Закройте другую вкладку или приложение и обновите страницу.',
      });
      return;
    }
    self.onmessage = async ({ data: m }) => {
      try {
        need(ready || m.action === 'boot');
        const result = await run(m);
        ready = true;
        postMessage({ seq: m.seq, result });
      } catch (e) {
        postMessage({ seq: m.seq, error: e instanceof Error ? e.message : String(e) });
      }
    };
    postMessage({ ready: true });
    await new Promise(() => {});
  });
