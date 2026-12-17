import { fetchFromRelays } from '../engine/src/transport';
import { bindIO } from '../engine/src/io';
import qr from 'qrcode-generator';
import jsQR from 'jsqr';
import { makeCode, pair } from './packet';
const hosts = ['relay.damus.io', 'nos.lol', 'relay.primal.net'];
const $ = (id) => document.getElementById(id);
const clock = () => performance.now(),
  ms = (t) => Math.round(t * 10) / 10;
const bytes = (v) => new TextEncoder().encode(v).byteLength;
const cleanReason = (x) =>
  [
    'auth-required',
    'restricted',
    'rate-limited',
    'blocked',
    'invalid',
    'duplicate',
    'error',
    'unsupported',
    'pow',
    'payment-required',
  ].find((k) => typeof x === 'string' && x.startsWith(k + ':')) || 'other';
let active, report;
function generate() {
  const code = makeCode();
  $('code').value = code;
  const q = qr(0, 'M');
  q.addData('p2pk2.' + code);
  q.make();
  const c = $('qr'),
    size = q.getModuleCount();
  c.width = c.height = (size + 8) * 10;
  const g = c.getContext('2d');
  g.fillStyle = 'white';
  g.fillRect(0, 0, c.width, c.height);
  g.fillStyle = 'black';
  for (let i = 0; i < size; i++)
    for (let j = 0; j < size; j++) if (q.isDark(i, j)) g.fillRect((j + 4) * 10, (i + 4) * 10, 10, 10);
}
function configure() {
  const role = $('role').value;
  $('pair').hidden = !['send', 'receive'].includes(role);
  $('showqr').hidden = $('new').hidden = role !== 'receive';
  $('scan').hidden = role !== 'send';
  $('code').readOnly = role !== 'send';
  $('consent').hidden = role === 'read';
  $('allow').checked = false;
  $('size').hidden = !['send', 'loop'].includes(role);
  $('code').value = '';
  $('qrHelp').textContent = '';
  if (role === 'receive') generate();
  $('go').textContent = {
    receive: 'Начать приём',
    send: 'Отправить перемещение',
    loop: 'Проверить доставку',
    read: 'Проверить доступность',
  }[role];
  $('tip').textContent = {
    receive:
      'Сначала запустите приём. Когда появится «Слушаю», у второго устройства будет до 2 минут на отправку. Оставьте код на экране.',
    send: 'Сфотографируйте QR получателя или вставьте его код. Убедитесь, что там запущен приём. Для нового опыта получите новый код.',
    loop: 'Две стороны на одном устройстве используют независимые подключения к каждому реле. Это контроль перед проверкой между сетями.',
    read: 'По одному запросу на реле. Публикаций нет. Завершение пустого запроса не подтверждает доставку.',
  }[role];
}
$('role').onchange = configure;
$('new').onclick = generate;
$('file').onchange = async () => {
  const file = $('file').files[0];
  if (!file) return;
  $('file').value = '';
  $('qrHelp').textContent = 'Читаю QR…';
  let bmp;
  try {
    if (file.size > 25000000) throw Error();
    bmp = await createImageBitmap(file);
    const c = document.createElement('canvas'),
      s = Math.min(1, 1500 / Math.max(bmp.width, bmp.height));
    c.width = Math.floor(bmp.width * s);
    c.height = Math.floor(bmp.height * s);
    const ctx = c.getContext('2d');
    ctx.drawImage(bmp, 0, 0, c.width, c.height);
    const result = jsQR(ctx.getImageData(0, 0, c.width, c.height).data, c.width, c.height);
    if (!result?.data.startsWith('p2pk2.')) throw Error();
    const code = result.data.slice(6);
    pair(code);
    if (!active && $('role').value === 'send') {
      $('code').value = code;
      $('qrHelp').textContent = 'Код считан';
    }
  } catch {
    $('qrHelp').textContent = 'Не удалось разобрать QR. Снимите ближе или введите код.';
  } finally {
    bmp?.close();
  }
};
function lock(running) {
  for (const el of document.querySelectorAll('input,select,#new,#go')) el.disabled = running;
  $('stop').disabled = !running;
  $('save').disabled = !report || running;
}
function draw() {
  const all = report.routes;
  $('results').replaceChildren();
  for (const r of all) {
    const row = document.createElement('article'),
      title = document.createElement('strong'),
      info = document.createElement('small');
    title.textContent = r.host + ' · ' + { receive: 'приём', send: 'отправка', read: 'чтение' }[r.role];
    const parts = [];
    if (r.open_ms != null) parts.push('открытие ' + r.open_ms + ' мс');
    if (r.eose_ms != null) parts.push('EOSE ' + r.eose_ms + ' мс');
    if (r.applied_ms != null)
      parts.push((r.duplicate ? 'повтор проверен за ' : 'применено за ') + r.applied_ms + ' мс');
    if (r.ok_ms != null) parts.push('OK ' + r.ok_ms + ' мс');
    if (r.rtt_ms != null) parts.push('туда и обратно ' + r.rtt_ms + ' мс');
    if (r.recheck) parts.push('новое соединение · ' + r.recheck.outcome);
    if (r.rejected) parts.push('отказ · ' + r.rejected);
    if (r.invalid) parts.push('отклонено ' + r.invalid);
    if (r.closed) parts.push('подписка закрыта · ' + r.closed);
    if (r.end) parts.push(r.end);
    info.textContent = parts.join(' · ') || 'Подключение…';
    row.append(title, info);
    $('results').append(row);
  }
  $('json').textContent = JSON.stringify(report, null, 2);
}
function start(role, session, pad) {
  const startAt = clock(),
    timers = new Set(),
    sockets = new Set(),
    tasks = new Set();
  const move = ['send', 'loop'].includes(role) ? session.move(pad) : null;
  if (move) report.marker = session.marker(move.id);
  let launchingLoop = role === 'loop',
    applied,
    receipt,
    finishing = false,
    sequence = 0;
  const elapsed = () => ms(clock() - startAt);
  function later(ms, fn) {
    const id = setTimeout(() => {
      timers.delete(id);
      if (!finishing) fn();
    }, ms);
    timers.add(id);
    return id;
  }
  function cancel(id) {
    clearTimeout(id);
    timers.delete(id);
  }
  function close(ws) {
    if (!ws) return;
    ws.onclose = ws.onerror = ws.onmessage = ws.onopen = null;
    sockets.delete(ws);
    try {
      ws.close();
    } catch {}
  }
  function connect(host) {
    const ws = new WebSocket('wss://' + host);
    sockets.add(ws);
    return ws;
  }
  // The field page owns one IO binding per run. Only N2 readbacks use
  // this adapter. Live subscriptions have an independent socket lifecycle.
  const rereads = new Map(),
    abort = new AbortController();
  const restore = bindIO({
    now: Date.now,
    timer: (fn, timeout) => setTimeout(fn, timeout),
    cancel: (id) => clearTimeout(id),
    connect(url) {
      const ctx = rereads.get(url);
      if (!ctx || finishing) throw Error('inactive');
      const { rec, at, host } = ctx;
      const ws = connect(host);
      const stop = () => port.onclose?.();
      const port = {
        close() {
          abort.signal.removeEventListener('abort', stop);
          close(ws);
        },
        send(raw) {
          rec.tx_bytes += bytes(raw);
          ws.send(raw);
        },
      };
      abort.signal.addEventListener('abort', stop, { once: true });
      ws.onopen = () => {
        rec.open_ms = ms(clock() - at);
        port.onopen();
      };
      ws.onerror = () => port.onerror();
      ws.onclose = () => port.onclose();
      ws.onmessage = (e) => {
        if (
          typeof e.data !== 'string' ||
          e.data.length > 24576 ||
          (rec.rx_bytes += bytes(e.data)) > 100000
        ) {
          rec.limit = true;
          port.onerror();
          return;
        }
        port.onmessage(e);
      };
      return port;
    },
  });
  function finish(status) {
    if (finishing) return;
    finishing = true;
    abort.abort();
    restore();
    for (const { rec } of rereads.values()) rec.outcome = 'прервано';
    for (const id of timers) clearTimeout(id);
    for (const ws of sockets) close(ws);
    for (const task of tasks) task.end ??= status;
    const routes = report.routes.filter((r) => r.role === (role === 'loop' ? 'send' : role));
    const ok = routes.filter((r) => r.ok_ms != null),
      ack = routes.filter((r) => r.rtt_ms != null);
    report.status = status;
    report.elapsed_ms = elapsed();
    report.summary = {
      opened: routes.filter((r) => r.open_ms != null).length,
      eose: routes.filter((r) => r.eose_ms != null).length,
      accepted: ok.length,
      quorum: role === 'read' ? null : ok.length >= 2,
      verified_receipts: ack.length,
      first_receipt_ms: ack.length ? Math.min(...ack.map((r) => r.receipt_at_ms)) : null,
      applied: report.routes.filter((r) => r.first_application).length,
      verified_moves: report.routes.filter((r) => r.applied_ms != null).length,
      read_back: routes.filter((r) => r.recheck?.outcome === 'найдено').length,
    };
    const s = report.summary;
    $('status').textContent =
      (status === 'finished'
        ? 'Завершено'
        : status === 'hidden'
          ? 'Вкладка скрыта · опыт остановлен'
          : 'Остановлено') +
      '\n' +
      (role === 'read'
        ? 'Подключения ' + s.opened + '/3 · EOSE ' + s.eose + '/3'
        : role === 'receive'
          ? 'Получено и проверено на ' + s.verified_moves + '/3 реле · OK квитанции ' + s.accepted + '/3'
          : 'OK ' +
            s.accepted +
            '/3 · квитанции получателя ' +
            s.verified_receipts +
            '/3 · повторное чтение ' +
            s.read_back +
            '/3');
    draw();
    active = null;
    lock(false);
    $('allow').checked = false;
    if (role === 'receive') generate();
    else $('code').value = '';
  }
  active = { finish };
  function checkDone() {
    if (!launchingLoop && tasks.size === 0) finish('finished');
    else draw();
  }
  // A fresh socket asks for the board tag, not merely an id lookup.
  async function readBack(row, done) {
    const at = clock(),
      url = 'wss://' + row.host;
    const rec = (row.recheck = { outcome: 'ожидание', engine: 'N2', rx_bytes: 0, tx_bytes: 0 });
    rereads.set(url, { rec, at, host: row.host });
    const attempt = {
      mark(stage, phase, fields, outcome) {
        if (!finishing && stage === 'relay' && phase === 'end') rec.terminal = outcome;
      },
    };
    try {
      const data = await fetchFromRelays({
        relays: [url],
        kind: 1979,
        boardTag: session.tag,
        depth: 'head',
        signal: abort.signal,
        attempt,
      });
      if (finishing) return;
      rec.eose = !!data.relayCount;
      rec.partial = !!data.partialCount;
      const found = data.events.find((e) => e.id === move.id);
      if (found) {
        session.accept(found);
        rec.outcome = 'найдено';
      } else rec.outcome = rec.eose ? 'нет записи' : 'неполный ответ';
    } catch {
      if (!finishing) rec.outcome = rec.limit ? 'лимит' : rec.terminal || 'ошибка';
    } finally {
      rereads.delete(url);
      if (!finishing) {
        rec.elapsed_ms = ms(clock() - at);
        done();
        draw();
      }
    }
  }
  function launch(host, side) {
    const r = { host, role: side, tx_bytes: 0, rx_bytes: 0, invalid: 0, opened_at_ms: elapsed() };
    report.routes.push(r);
    tasks.add(r);
    let ws,
      ended = false,
      published,
      received,
      readDone = side !== 'send',
      primary = false,
      quiet,
      readStarted = false;
    const sub = 'n2-' + ++sequence,
      opening = clock();
    const deadline = later(10000, () => end('таймаут открытия'));
    function complete() {
      if (primary && readDone) {
        tasks.delete(r);
        checkDone();
      }
    }
    function end(reason) {
      if (ended) return;
      ended = true;
      primary = true;
      r.end = reason;
      r.closed_at_ms = elapsed();
      close(ws);
      cancel(deadline);
      cancel(quiet);
      if (!readStarted) readDone = true;
      complete();
    }
    function send(frame) {
      const raw = JSON.stringify(frame);
      r.tx_bytes += bytes(raw);
      ws.send(raw);
    }
    function write(event) {
      published = clock();
      r.publish_at_ms = elapsed();
      send(['EVENT', event]);
      if (side === 'send') {
        readStarted = true;
        later(3000, () =>
          readBack(r, () => {
            readDone = true;
            complete();
          }),
        );
      }
    }
    function settle() {
      if (r.closed && (r.ok_ms != null || r.rejected)) return end('CLOSED');
      if (side === 'send' && received && (r.ok_ms != null || r.rejected)) end('ответ проверен');
      if (side === 'receive' && received && (r.ok_ms != null || r.rejected)) end('приём завершён');
    }
    try {
      ws = connect(host);
    } catch {
      later(0, () => end('ошибка открытия'));
      return;
    }
    ws.onopen = () => {
      cancel(deadline);
      r.open_ms = ms(clock() - opening);
      const filter = { kinds: [1979], '#d': [session.tag], limit: 4 };
      if (side !== 'read') filter.authors = [session.authors[side === 'send' ? 'receipt' : 'move']];
      send(['REQ', sub, filter]);
      if (side === 'send') write(move);
      if (side === 'receive' && role === 'receive')
        $('status').textContent =
          'Слушаю · можно отправлять. Подключено ' +
          report.routes.filter((row) => row.role === 'receive' && row.open_ms != null).length +
          '/3';
      quiet = later(
        side === 'receive' && role === 'receive' ? 120000 : side === 'read' ? 10000 : 22500,
        () => end('предел ожидания'),
      );
      draw();
    };
    ws.onmessage = (e) => {
      if (typeof e.data !== 'string' || e.data.length > 24576) return end('лимит кадра');
      r.rx_bytes += bytes(e.data);
      if (r.rx_bytes > 160000) return end('лимит данных');
      try {
        const [kind, id, data, reason] = JSON.parse(e.data);
        if (kind === 'AUTH') {
          r.auth_required = true;
          return;
        }
        if (kind === 'NOTICE') {
          r.notices = (r.notices || 0) + 1;
          return;
        }
        if (kind === 'OK' && published != null && id === (side === 'send' ? move : receipt)?.id) {
          if (r.ok_ms == null && !r.rejected) {
            if (data === true) r.ok_ms = ms(clock() - published);
            else r.rejected = cleanReason(reason);
          }
          settle();
          draw();
          return;
        }
        if (id !== sub) return;
        if (kind === 'CLOSED') {
          r.closed = cleanReason(data);
          if (published == null || r.ok_ms != null || r.rejected) return end('CLOSED');
          return;
        }
        if (kind === 'EOSE') {
          r.eose_ms ??= ms(clock() - opening - r.open_ms);
          if (side === 'read') return end('EOSE');
          draw();
          return;
        }
        if (kind !== 'EVENT' || received || side === 'read') return;
        const at = clock();
        if (side === 'send') {
          session.confirm(data, move.id);
          received = true;
          r.rtt_ms = ms(clock() - published);
          r.receipt_at_ms = elapsed();
          $('card').textContent = 'Квитанция проверена · Готово';
        } else {
          session.accept(data);
          if (applied && applied !== data.id) throw Error('wrong session');
          received = true;
          if (!applied) {
            applied = data.id;
            report.marker = session.marker(data.id);
            $('card').textContent = 'Тестовая карточка · Готово';
            r.first_application = true;
            r.applied_ms = ms(clock() - at);
            receipt = session.receipt(data.id);
            // Keep the remaining relay subscriptions alive for stragglers.
            if (role === 'receive') later(18000, () => finish('finished'));
          } else {
            r.duplicate = true;
            r.applied_ms = ms(clock() - at);
          }
          r.arrival = r.eose_ms == null ? 'before_eose' : 'after_eose';
          r.event_at_ms = elapsed();
          write(receipt);
          cancel(quiet);
          quiet = later(10000, () => end('нет OK квитанции'));
        }
        settle();
        draw();
      } catch {
        r.invalid++;
        if (r.invalid >= 8) end('слишком много ошибок');
      }
    };
    ws.onclose = (e) => {
      r.close_code = e.code;
      end('сокет закрыт');
    };
    ws.onerror = () => end('ошибка WebSocket');
  }
  for (const host of hosts) launch(host, role === 'loop' ? 'receive' : role);
  if (role === 'loop')
    later(1800, () => {
      launchingLoop = false;
      for (const host of hosts) launch(host, 'send');
    });
  later(role === 'receive' ? 145000 : 48000, () => finish('finished'));
  draw();
}
$('go').onclick = () => {
  if (active) return;
  const role = $('role').value;
  if (role !== 'read' && !$('allow').checked) {
    $('status').textContent = 'Для публикации отметьте разрешение перед запуском.';
    return;
  }
  let session;
  try {
    session = pair(['receive', 'send'].includes(role) ? $('code').value.trim() : makeCode());
  } catch {
    $('status').textContent = 'Неверный код. Перенесите код получателя целиком.';
    return;
  }
  const pad = Number($('pad').value);
  report = {
    schema: 'network.field/1',
    build: buildId,
    session: session.session,
    role,
    device: $('device').value,
    network: $('net').value,
    created: new Date().toISOString(),
    pad: ['send', 'loop'].includes(role) ? pad : null,
    routes: [],
    status: 'running',
  };
  $('status').textContent = 'Открываю соединения…';
  $('card').textContent = 'Тестовая карточка · Планы';
  lock(true);
  start(role, session, pad);
};
$('stop').onclick = () => active?.finish('stopped');
document.addEventListener('visibilitychange', () => {
  if (document.hidden) active?.finish('hidden');
});
window.addEventListener('pagehide', () => active?.finish('hidden'));
$('save').onclick = () => {
  if (!report || active) return;
  const a = document.createElement('a');
  a.href = URL.createObjectURL(
    new Blob([JSON.stringify(report, null, 2)], { type: 'application/json' }),
  );
  a.download = 'network-field-' + report.session + '-' + report.role + '.json';
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
};
configure();

// Both clocks are local to their browser. No cross-device subtraction.
function comparePair(files) {
  const tx = files.find((d) => d.role === 'send'),
    rx = files.find((d) => d.role === 'receive');
  if (
    !tx ||
    !rx ||
    !files.every(
      (d) =>
        d.schema === 'network.field/1' &&
        Array.isArray(d.routes) &&
        d.routes.length === 3 &&
        hosts.every((h) => d.routes.some((r) => r.host === h && r.role === d.role)),
    )
  )
    throw Error();
  if (
    !tx.session ||
    tx.session !== rx.session ||
    tx.build !== rx.build ||
    (rx.marker && rx.marker !== tx.marker)
  )
    return 'Разные сеансы, записи или версии. Возьмите два JSON одной пары.';
  const isMs = (x) => Number.isFinite(x) && x >= 0;
  const fmt = (x) => (isMs(x) ? x + ' мс' : 'нет');
  const lines = [];
  if (files.some((d) => d.status !== 'finished'))
    lines.push('Опыт прерван. Пропуски не показывают надёжность реле.');
  for (const h of hosts) {
    const a = tx.routes.find((r) => r.host === h),
      b = rx.routes.find((r) => r.host === h);
    const got = isMs(b.applied_ms),
      reply = isMs(a.rtt_ms),
      saved = a.recheck?.outcome === 'найдено';
    let note;
    if (got && reply) note = 'Перенос и ответ подтверждены.';
    else if (reply) note = 'Есть квитанция. Проверьте полноту отчёта получателя.';
    else if (got)
      note = b.rejected
        ? 'Получено. Реле отклонило квитанцию.'
        : 'Получено. Отправитель не увидел квитанцию.';
    else if (!isMs(a.open_ms)) note = 'Нет соединения на отправителе.';
    else if (a.rejected) note = 'Реле отклонило публикацию.';
    else if (!isMs(b.open_ms)) note = 'Нет соединения на получателе.';
    else if (b.closed) note = 'Реле закрыло подписку получателя.';
    else if (saved) note = 'Запись читается. Получатель её не подтвердил.';
    else note = 'Доставка не подтверждена.';
    lines.push(
      h +
        '\n' +
        note +
        '\nOK записи ' +
        fmt(a.ok_ms) +
        ' · проверка у получателя ' +
        fmt(b.applied_ms) +
        ' · OK ответа ' +
        fmt(b.ok_ms) +
        ' · RTT ' +
        fmt(a.rtt_ms) +
        ' · чтение N2 ' +
        (saved ? 'успешно' : a.recheck ? 'без подтверждения' : 'нет пробы'),
    );
  }
  return lines.join('\n\n');
}
$('reports').onchange = async () => {
  const files = [...$('reports').files];
  $('reports').value = '';
  try {
    if (files.length !== 2 || files.some((f) => f.size > 100000)) throw Error();
    $('diagnosis').textContent = comparePair(
      await Promise.all(files.map(async (f) => JSON.parse(await f.text()))),
    );
  } catch {
    $('diagnosis').textContent = 'Нужны два JSON N2 Интернет, один с каждой стороны.';
  }
};
