const $ = (id) => document.getElementById(id);
const titles = [
  'Реле и таймауты',
  'Передача байтов',
  'Передача JSON',
  'Подписи и шифрование',
  'Восстановление журнала',
  'Перемещение во время обмена',
  'Оболочка PWA',
];
const tips = [
  'Три сетевых профиля ПК · движок и Android',
  'От 1 КиБ до 1 МиБ',
  'Сериализация и разбор событий',
  'Проверка подмены и неверного ключа',
  'Обратный порядок и дубликаты',
  'Контроль, пауза 1 200 мс и повтор отправки',
  'Тестовая доска · две колонки',
];
const served = payload.served && location.protocol === 'http:' && location.hostname === '127.0.0.1';
$('pair').hidden = !served;
$('intro').textContent = served
  ? 'L0–L6 · Локальные проверки с HTTP и оболочкой PWA. Все доски и ключи синтетические.'
  : 'L0–L5 · Автономные проверки без доступа к сети и доскам. Для L6 запустите lab.py serve в отдельной копии network.';
$('progress').max = served ? 7 : 6;
let report,
  worker,
  frame,
  dbName,
  timer,
  serial = 0;
const reset = () => {
  $('rows').innerHTML = titles
    .map(
      (title, i) =>
        '<article><div class="line"><strong><b>L' +
        i +
        '</b>' +
        title +
        '</strong><i id="s' +
        i +
        '">' +
        (i === 6 && !served ? 'Сервер' : 'Ожидание') +
        '</i></div><small id="m' +
        i +
        '">' +
        (i === 6 && !served ? 'Требуется локальный запуск' : tips[i]) +
        '</small></article>',
    )
    .join('');
  $('progress').value = 0;
};
reset();
function describe(i, d) {
  if (i === 0)
    return (
      'Первый ответ → завершение · ' +
      d
        .filter((r) => r.variant === 'engine' && r.mode === 'all')
        .map((r) => r.first_ms + ' → ' + r.finish_ms)
        .join(' / ') +
      ' мс'
    );
  if (i === 1)
    return (
      d.route + ' · ' + d.rows.map((r) => r.bytes_each_way / 1024 + ' КиБ за ' + r.rtt_ms + ' мс').join(' · ')
    );
  if (i === 2) return d.count + ' событий · ' + d.bytes + ' Б · обмен ' + d.rtt_ms + ' мс';
  if (i === 3) return d.count + ' событий · подпись ' + d.sign_ms + ' мс · проверка ' + d.verify_ms + ' мс';
  if (i === 4)
    return d.received + ' записей → ' + d.unique + ' уникальных · свёртка ' + d.projection_ms + ' мс';
  return (
    'До первого реле · без паузы ' +
    d.trials[0].first_rx_ms +
    ' мс · с паузой ' +
    d.trials[1].first_rx_ms +
    ' мс'
  );
}
function render(x) {
  const i = x.level,
    el = $('s' + i);
  el.textContent = { running: 'Идёт тест', pass: 'Пройдено', fail: 'Ошибка' }[x.status];
  el.className = x.status;
  if (x.status === 'running') {
    $('state').textContent = 'L' + i + ' · ' + titles[i];
    return;
  }
  report.rows.push(x);
  $('progress').value = report.rows.length;
  $('m' + i).textContent = x.error || describe(i, x.data);
}
function lock(v) {
  for (const name of ['variant', 'count', 'go', 'live']) $(name).disabled = v;
  $('stop').disabled = !v;
  $('save').disabled = v || !report;
}
function finish(status) {
  serial++;
  clearTimeout(timer);
  worker?.terminate();
  frame?.remove();
  frame = worker = null;
  if (dbName) {
    indexedDB.deleteDatabase(dbName);
    dbName = null;
  }
  report.status = status;
  $('report').textContent = JSON.stringify(report, null, 2);
  $('state').textContent =
    status === 'pass'
      ? 'Готово · ' + report.rows.length + ' проверок'
      : status === 'live'
        ? 'Сетевая проба завершена'
        : status === 'stop'
          ? 'Остановлено'
          : 'Проверка не завершена';
  document.querySelectorAll('i.running').forEach((e) => {
    e.textContent = 'Прервано';
    e.className = '';
  });
  lock(false);
}
function shell() {
  render({ level: 6, status: 'running' });
  frame = document.createElement('iframe');
  frame.title = 'Тестовая PWA';
  frame.src = '/' + report.variant + '/shell/';
  $('shell').append(frame);
}
addEventListener('message', (e) => {
  if (!frame || e.source !== frame.contentWindow || e.origin !== location.origin || !e.data?.shell) return;
  if (e.data.db) {
    if (/^network[.]n0[.][0-9a-f-]{36}$/.test(e.data.db)) dbName = e.data.db;
    return;
  }
  const { trials, error } = e.data;
  render({ level: 6, status: error ? 'fail' : 'pass', error, data: { trials } });
  finish(error ? 'fail' : 'pass');
});
function begin() {
  serial++;
  reset();
  $('liveRows').textContent = '';
  $('report').textContent = '';
  report = {
    schema: 1,
    started: new Date().toISOString(),
    variant: $('variant').value,
    local: served,
    rows: [],
  };
  lock(true);
}
$('go').onclick = () => {
  begin();
  const id = serial,
    variant = payload[report.variant];
  report.sha256 = variant.sha256;
  report.engine_sha256 = variant.engine;
  report.schema = 'network.controls/2';
  report.fixed = {L3_signatures:100,L5_cards:1,L6_cards:1,hold_ms:1200};
  const n = Number($('count').value);
  report.n = n;
  const url = URL.createObjectURL(
    new Blob([Uint8Array.from(atob(variant.js), (c) => c.charCodeAt(0))], { type: 'text/javascript' }),
  );
  try {
    worker = new Worker(url);
    worker.onerror = () => {
      if (serial === id) finish('fail');
    };
    worker.onmessage = ({ data }) => {
      if (serial !== id) return;
      if (!data.done) return render(data);
      if (!data.failed && served) shell();
      else finish(data.failed ? 'fail' : 'pass');
    };
    worker.postMessage({ n, url: served ? location.origin + '/echo' : null });
    timer = setTimeout(() => finish('fail'), 90000);
  } catch {
    finish('fail');
  } finally {
    URL.revokeObjectURL(url);
  }
};
const sockets = new Set();
$('stop').onclick = () => {
  finish('stop');
  for (const ws of sockets) ws.close();
};
$('save').onclick = () => {
  const link = document.createElement('a');
  link.href = URL.createObjectURL(new Blob([$('report').textContent], { type: 'application/json' }));
  link.download = 'network-' + report.variant + '-' + Date.now() + '.json';
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 3000);
};
const token = () =>
  Array.from(crypto.getRandomValues(new Uint8Array(24)), (b) => b.toString(16).padStart(2, '0')).join('');
function probe(host, round) {
  return new Promise((resolve) => {
    let ws,
      limit,
      sub,
      phase = 0,
      ended = false,
      t = performance.now();
    const row = { host, round, open_ms: null, first_ms: null, repeat_ms: null };
    const end = (outcome) => {
      if (ended) return;
      ended = true;
      clearTimeout(limit);
      sockets.delete(ws);
      ws?.close();
      resolve({ ...row, outcome });
    };
    const deadline = () => {
      clearTimeout(limit);
      limit = setTimeout(
        () => end(['open_timeout', 'first_timeout', 'repeat_timeout'][phase]),
        phase ? 8000 : 10000,
      );
    };
    const send = () => {
      phase++;
      sub = token().slice(0, 14);
      t = performance.now();
      deadline();
      ws.send(JSON.stringify(['REQ', sub, { kinds: [1979], '#d': [token()], limit: 250 }]));
    };
    try {
      ws = new WebSocket('wss://' + host);
    } catch {
      return end('blocked');
    }
    sockets.add(ws);
    deadline();
    ws.onopen = () => {
      if (!ended) {
        row.open_ms = Math.round(performance.now() - t);
        send();
      }
    };
    ws.onclose = () => end('socket_closed');
    ws.onerror = () => end('socket_error');
    ws.onmessage = (e) => {
      if (ended) return;
      try {
        const [type, id, reason] = JSON.parse(e.data);
        if (id !== sub) return;
        if (type === 'CLOSED') {
          const code = String(reason).split(':')[0];
          row.reason = [
            'auth-required',
            'restricted',
            'rate-limited',
            'blocked',
            'invalid',
            'error',
          ].includes(code)
            ? code
            : 'other';
          return end('CLOSED');
        }
        if (type === 'EVENT') return end('unexpected_event');
        if (type !== 'EOSE') return;
        row[phase === 1 ? 'first_ms' : 'repeat_ms'] = Math.round(performance.now() - t);
        ws.send(JSON.stringify(['CLOSE', sub]));
        if (phase === 1) send();
        else end('OK');
      } catch {
        end('invalid');
      }
    };
  });
}
$('live').onclick = async () => {
  begin();
  const id = serial;
  report.variant = 'live';
  report.samples = [];
  for (let i = 1; i <= 3; i++) {
    $('state').textContent = 'Реле · раунд ' + i + '/3';
    const batch = await Promise.all(
      ['relay.damus.io', 'nos.lol', 'relay.primal.net'].map((h) => probe(h, i)),
    );
    if (id !== serial) return;
    report.samples.push(...batch);
    $('liveRows').textContent = report.samples
      .map(
        (x) =>
          x.round +
          ' · ' +
          x.host +
          ' · ' +
          x.outcome +
          ' · ' +
          [x.open_ms, x.first_ms, x.repeat_ms].map((v) => v ?? '—').join(' / ') +
          ' мс',
      )
      .join('\n');
  }
  finish('live');
};
