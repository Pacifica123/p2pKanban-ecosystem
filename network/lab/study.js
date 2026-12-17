import { plans, armOrder, historyKey, attempts, estimate, totals } from './plans.mjs';
import { fixture } from './peer';
import { verifyEvent } from 'nostr-tools/pure';
import { openRoamingEvent, sealRoamingEvent } from '../engine/src/features/roaming/codec';
import {
  applyRoamingEvents as apply,
  EMPTY_ROAMING_APPLY_STATE as empty,
} from '../engine/src/features/roaming/merge';
const $ = (id) => document.getElementById(id),
  time = () => performance.timeOrigin + performance.now(),
  ms = (x) => Math.round(x * 100) / 100,
  bytes = (s) => new TextEncoder().encode(s).length,
  urls = ['wss://a.invalid', 'wss://b.invalid', 'wss://c.invalid'],
  uuid = () => crypto.randomUUID(),
  wait = (n) => new Promise((r) => setTimeout(r, n));
function check(v, label) {
  if (!v) throw Error(label);
}
function request(q) {
  return new Promise((ok, no) => {
    q.onsuccess = () => ok(q.result);
    q.onerror = () => no(q.error);
  });
}
function store(db, value) {
  return new Promise((ok, no) => {
    const tx = db.transaction('rx', 'readwrite', { durability: 'strict' });
    tx.objectStore('rx').put(value, 'state');
    tx.oncomplete = () => ok();
    tx.onabort = () => no(tx.error);
  });
}
function random(seed) {
  let x = seed;
  return () => {
    x = (Math.imul(x, 1664525) + 1013904223) >>> 0;
    return x / 4294967296;
  };
}
const decode = (s) => Uint8Array.from(atob(s), (x) => x.charCodeAt(0));
async function digest(data) {
  return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', data)), (b) =>
    b.toString(16).padStart(2, '0'),
  ).join('');
}
function canonical(snapshot) {
  return JSON.stringify(
    snapshot.cards
      .map((c) => [c.id, c.boardId, c.title, c.columnId, c.description ?? null, c.isArchived])
      .sort((a, b) => a[0].localeCompare(b[0])),
  );
}
async function scenario(p, signal) {
  const peer = fixture(undefined, urls),
    rng = random(p.seed),
    ids = Array.from({ length: 12 }, uuid),
    replicas = [uuid(), uuid(), uuid()];
  const oracle = new Map([[peer.cardId, structuredClone(peer.goal.cards[0])]]);
  const history = [],
    checked = [],
    created = Math.floor(Date.now() / 1000) - p.n - 30;
  // Same signed history for all arms. Randomness of crypto is never seeded.
  for (let i = 0; i <= p.n; i++) {
    if (i % 20 === 0) {
      await wait(0);
      signal.throwIfAborted();
      $('state').textContent = 'Подготовка подписей · ' + i + ' / ' + p.n;
    }
    const late = i === p.n,
      id = late ? uuid() : ids[i < 12 ? i : Math.floor(rng() * ids.length)],
      r = i % 3;
    const card = {
      ...peer.fact.payload.card,
      id,
      title: late ? 'Поздняя правка' : 'Карточка ' + (i + 1),
      description: 'x'.repeat(p.pad),
    };
    if (!late) oracle.set(id, card);
    const event = {
      ...peer.fact,
      eventId: uuid(),
      entityId: id,
      replicaId: replicas[r],
      replicaSeq: 1 + Math.floor(i / 3),
      logicalClock: i + 3,
      payload: { card },
    };
    const w = peer.wire(
      '',
      sealRoamingEvent(event, peer.key, peer.tag, crypto.getRandomValues(new Uint8Array(24))),
      undefined,
      created + i,
    );
    check(verifyEvent(structuredClone(w)), 'history signature');
    history.push(w);
    checked.push(openRoamingEvent(w.content, peer.key, peer.tag));
  }
  const late = history.pop(),
    tail = checked.pop();
  const initial = apply(structuredClone(peer.goal), empty, checked);
  // Generated writes have strictly increasing clocks. Predict the winners without the reducer.
  check(
    canonical(initial.snapshot) === canonical({ cards: [...oracle.values()] }),
    'independent cold oracle',
  );
  const final = { cards: [...oracle.values(), tail.payload.card] };
  final.cards.find((c) => c.id === peer.cardId).columnId = peer.col2;
  return {
    peer,
    initial,
    history,
    late,
    tail,
    expected: canonical(final),
    fingerprint: await digest(new TextEncoder().encode(JSON.stringify([...history, late].map((w) => w.id)))),
  };
}
let current, report, batch, activeTrial;
async function trial(p, sc, row, signal) {
  const { peer, history, initial, late, tail, expected } = sc;
  peer.resetMailbox();
  const name = 'network.n1.' + uuid(),
    receiver = name + '.rx',
    start = time(),
    pending = new Map(),
    sockets = new Map(),
    timers = new Set();
  const clocks = {},
    arm = row.arm === 'B' ? 'assets' : 'baseline',
    stats = (row.traffic = {});
  let db,
    worker,
    seq = 0,
    phase = 'cold',
    nextFree = 0,
    move,
    received,
    origin,
    finished = false;
  const abort = new Promise((_, no) => {
    const timeout = setTimeout(() => no(Error('timeout')), 90000);
    timers.add(timeout);
    signal.onabort = () => no(Error('stop'));
  });
  let fail;
  const fatal = new Promise((_, no) => (fail = no));
  const once = () => {
    let resolve;
    const promise = new Promise((ok) => (resolve = ok));
    return { promise, resolve };
  };
  const held = once(),
    visible = once(),
    ready = once(),
    third = once();
  const relay = urls.map((url, i) => ({
    url,
    i,
    store: new Map(history.map((w) => [w.id, w])),
    acks: new Set(),
  }));
  const streaming = p.delivery !== 'page';
  const lines = [0, 0, 0];
  row.delivery = streaming ? 'stream' : 'page';
  const jitter = random(p.seed + row.block);
  const delays = relay.map(() => Array.from({ length: 40 }, () => Math.floor(jitter() * p.jitter)));
  row.jitter_ms = delays.map((a) => a.slice(0, 3));
  const set = (fn, n) => {
    const t = setTimeout(
      () => {
        timers.delete(t);
        if (!finished)
          try {
            fn();
          } catch (e) {
            fail(e);
          }
      },
      Math.max(n, 0),
    );
    timers.add(t);
  };
  const read = () => request(db.transaction('rx').objectStore('rx').get('state'));
  function send(m) {
    if (!finished) worker.postMessage(m);
  }
  function call(action, data = {}) {
    if (finished) throw Error('expired');
    return new Promise((ok, no) => {
      pending.set(++seq, { ok, no });
      send({ seq, id: peer.boardId, action, ...data });
    });
  }
  const traffic = () => (stats[phase] ??= { rx: 0, tx: 0, pages: [0, 0, 0], events: 0 });
  async function consume(w) {
    clocks.T6 = time();
    check(
      verifyEvent(w) &&
        w.pubkey === peer.author &&
        w.kind === 1979 &&
        w.tags.some((t) => t[0] === 'd' && t[1] === peer.tag),
      'receiver signature or authority',
    );
    const op = openRoamingEvent(w.content, peer.key, peer.tag);
    check(
      op.entityId === peer.cardId &&
        op.boardId === peer.boardId &&
        op.operation === 'card.put' &&
        op.payload.card.columnId === peer.col2,
      'wrong move',
    );
    const prev = await read(),
      result = apply(prev.snapshot, prev.state, [op]);
    check(result.applied === 1, 'move not applied');
    await store(db, result);
    clocks.T7 = time();
    const saved = await read(),
      card = saved.snapshot.cards.find((c) => c.id === peer.cardId);
    check(
      !finished &&
        card.columnId === peer.col2 &&
        card.title === 'От узла' &&
        saved.state.seenEventIds.includes(op.eventId),
      'receiver readback',
    );
    $('remote').textContent =
      card.title + ' → ' + saved.snapshot.columns.find((c) => c.id === card.columnId).name;
    check($('remote').textContent === 'От узла → Готово', 'DOM');
    clocks.T8 = time();
    received = op.eventId;
    visible.resolve();
  }
  function io(m) {
    if (m.url) {
      const r = relay.find((r) => r.url === m.url);
      check(r, 'endpoint');
      const boot = new peer.Socket(m.url);
      boot.onmessage = ({ data }) => send({ socket: m.socket, raw: data });
      sockets.set(m.socket, { boot, r });
      send({ socket: m.socket, open: true });
      return;
    }
    const { boot, r } = sockets.get(m.socket),
      i = r.i;
    if (m.close) {
      boot.close();
      sockets.delete(m.socket);
      return;
    }
    const [kind, a, f] = JSON.parse(m.raw);
    if (kind === 'CLOSE') return;
    if (kind === 'REQ' && f['#d']?.[0] === peer.tag) {
      const count = traffic(),
        page = count.pages[i]++;
      count.tx += bytes(m.raw);
      const events = [...r.store.values()]
        .filter((e) => f.until === undefined || e.created_at <= f.until)
        .sort((a, b) => b.created_at - a.created_at)
        .slice(0, f.limit ?? 1000);
      const special = phase === 'hot' && i === 2 && !page;
      const frames = events.map((w) => JSON.stringify(['EVENT', a, w]));
      const closed = special && p.mode === 'closed';
      const end = JSON.stringify(closed ? ['CLOSED', a, 'error'] : ['EOSE', a]);
      const size = frames.reduce((n, x) => n + bytes(x), bytes(end));
      if (streaming) {
        // Share the nominal bandwidth equally. No time credit from idle links.
        const clock = time(),
          j = delays[i][page % 40];
        const sendPart = (pack, terminal) => {
          const length = pack.reduce((n, x) => n + bytes(x), 0);
          lines[i] = Math.max(lines[i], clock) + (length * 8 * 3) / (p.rate * 1000);
          const due = lines[i] - clock + j + (terminal && special && p.mode === 'hold' ? p.hold : 0);
          set(() => {
            if (!sockets.has(m.socket)) return;
            if (terminal && special) clocks.terminal = time();
            for (const raw of pack) send({ socket: m.socket, raw });
            count.rx += length;
            if (!terminal) count.events += pack.length;
          }, due);
        };
        // At most eight ordered EVENTs in each scheduling quantum.
        for (let off = 0; off < frames.length; off += 8) sendPart(frames.slice(off, off + 8), false);
        sendPart([end], true);
        if (special) held.resolve();
        return;
      }
      const t = time();
      nextFree = Math.max(t, nextFree) + (size * 8) / (p.rate * 1000);
      const delay = nextFree - t + delays[i][page % 40];
      set(() => {
        if (!sockets.has(m.socket)) return;
        for (const raw of frames) send({ socket: m.socket, raw });
        count.events += frames.length;
        count.rx += size - bytes(end);
        const finish = () => {
          if (!sockets.has(m.socket)) return;
          if (special) clocks.terminal = time();
          count.rx += bytes(end);
          send({ socket: m.socket, raw: end });
        };
        if (special && p.mode === 'hold') set(finish, p.hold);
        else finish();
      }, delay);
      if (special) held.resolve();
      return;
    }
    if (kind !== 'EVENT' || a.kind !== 1979) {
      boot.send(m.raw);
      return;
    }
    check(verifyEvent(a) && a.pubkey === peer.author, 'relay signature');
    if (!move) {
      move = a.id;
      clocks.T2 = m.signed;
      clocks.T3 = m.at;
      row.useful_bytes = bytes(JSON.stringify(a));
    }
    check(move === a.id, 'changed wire on retry');
    const count = traffic();
    count.tx += bytes(m.raw);
    const accept = phase !== 'hot' || p.mode !== 'deny' || i === 0;
    if (accept) {
      const fresh = !r.store.has(a.id);
      r.store.set(a.id, a);
      if (fresh && i === 0)
        set(() => consume(structuredClone(r.store.get(a.id))).catch(fail), 12 + delays[i][1]);
    }
    set(
      () => {
        const raw = JSON.stringify(['OK', a.id, accept, accept ? '' : 'denied']);
        if (accept) {
          r.acks.add(a.id);
          const n = relay.filter((x) => x.acks.has(a.id)).length;
          if (n === 3) clocks.last_ack_emitted = time();
        }
        count.rx += bytes(raw);
        send({ socket: m.socket, raw, ack: accept ? i + 1 : null });
      },
      10 + delays[i][2] + (i === 2 ? 180 : 0),
    );
  }
  async function run() {
    const req = indexedDB.open(receiver, 1);
    req.onupgradeneeded = () => req.result.createObjectStore('rx');
    db = await request(req);
    if (finished) {
      db.close();
      return;
    }
    await store(db, initial);
    if (finished) return;
    $('remote').textContent = 'От узла → Планы';
    const url = URL.createObjectURL(
      new Blob([input.proxy.replace('__DATABASE__', name), '\n', decode(input[arm].code)], {
        type: 'text/javascript',
      }),
    );
    try {
      worker = new Worker(url);
    } finally {
      URL.revokeObjectURL(url);
    }
    worker.onerror = (e) => fail(Error(e.message || 'Worker'));
    worker.onmessage = ({ data: m }) => {
      try {
        if (m.ackNumber) {
          if (m.ackNumber === 1) clocks.T4 = m.at;
          if (m.ackNumber === 2) clocks.T5 = m.at;
          if (m.ackNumber === 3) {
            clocks.third = m.at;
            third.resolve();
          }
          return;
        }
        if (m.socket) return io(m);
        if (m.ready) return ready.resolve();
        if (m.fatal) throw Error(m.fatal);
        const job = pending.get(m.seq);
        pending.delete(m.seq);
        if (m.error) job.no(Error(m.error));
        else job.ok(m.result);
      } catch (e) {
        fail(e);
      }
    };
    await ready.promise;
    await call('boot');
    await call('hello', { text: peer.invite, name: 'N2' });
    check((await call('poll')).step === 'done', 'join');
    const cold = time(),
      first = await call('sync');
    row.cold_ms = ms(time() - cold);
    row.cold_received = first.received;
    row.cold_partial = first.partial;
    row.cold_relays = first.relays;
    const view = await call('view');
    row.cold_count = view.count;
    check(
      !first.err &&
        canonical(view.s) === canonical(initial.snapshot) &&
        view.count === p.n + 1 &&
        first.received === p.n,
      'cold history ' + view.count + ' / ' + p.n,
    );
    phase = 'hot';
    relay[2].store.set(late.id, late);
    const pull = call('sync', { light: true }).then((result) => {
      clocks.pull = time();
      return result;
    });
    await Promise.race([
      held.promise,
      pull.then(() => {
        throw Error('no concurrent read');
      }),
    ]);
    origin = clocks.T0 = time();
    await call('edit', { kind: 'card.move', cardId: peer.cardId, input: { columnId: peer.col2 } });
    clocks.T1 = time();
    let denied = false;
    try {
      await call('send');
      clocks.done = time();
    } catch (e) {
      if (p.mode !== 'deny') throw e;
      denied = true;
    }
    const sync = await pull;
    row.partial = sync.partial;
    row.hot_read_ms = sync.ms;
    if (p.mode === 'closed') check(sync.partial > 0, 'CLOSED declared complete');
    if (p.mode === 'deny') {
      const v = await call('view');
      check(
        denied && v.pending === 1 && !clocks.T5 && relay.filter((r) => r.store.has(move)).length === 1,
        'quorum loss',
      );
      row.retained = true;
      phase = 'retry';
      await call('send');
      clocks.done = time();
    } else check(!sync.err, 'pull failed');
    await Promise.all([visible.promise, third.promise]);
    const v = await call('view');
    check(
      v.count === p.n + 3 &&
        v.pending === 0 &&
        canonical(v.s) === expected &&
        v.log.some((e) => e.entity === peer.cardId && !e.pending),
      'sender mismatch',
    );
    check(
      relay.every((r) => r.store.has(move)) && relay.filter((r) => r.store.has(late.id)).length === 1,
      'relay isolation',
    );
    const prev = await read(),
      lateWire = structuredClone(relay[2].store.get(late.id));
    check(verifyEvent(lateWire) && lateWire.pubkey === peer.sponsor, 'late signature');
    await store(
      db,
      apply(prev.snapshot, prev.state, [openRoamingEvent(lateWire.content, peer.key, peer.tag)]),
    );
    const final = await read();
    check(
      canonical(final.snapshot) === expected &&
        final.state.seenEventIds.includes(received) &&
        final.state.seenEventIds.includes(tail.eventId),
      'receiver mismatch',
    );
    check(
      clocks.T2 >= clocks.T1 &&
        Number.isFinite(clocks.terminal) &&
        clocks.T3 >= clocks.T2 &&
        clocks.T5 >= clocks.T4 &&
        clocks.T8 >= clocks.T7 &&
        clocks.T7 >= clocks.T6,
      'milestones',
    );
    row.milestones = {
      local: ms(clocks.T1 - origin),
      prepare: ms(clocks.T2 - clocks.T1),
      queue_after_sign: ms(clocks.T3 - clocks.T2),
      first_ok: ms(clocks.T4 - clocks.T3),
      quorum: ms(clocks.T5 - origin),
      committed: ms(clocks.T7 - origin),
      dom: ms(clocks.T8 - origin),
    };
    row.before_terminal = clocks.T8 < clocks.terminal;
    row.ack_before_third = clocks.done < clocks.third;
    row.useful_bytes += bytes(JSON.stringify(late));
    row.amplification = ms(
      (stats.hot.tx + stats.hot.rx + (stats.retry?.tx || 0) + (stats.retry?.rx || 0)) / row.useful_bytes,
    );
    row.known_skipped = sync.skipped;
    row.hot_bytes = stats.hot.rx;
    row.integrity = {
      cold_events: first.received,
      late_unique: true,
      pending: v.pending,
      receipts: relay.filter((r) => r.acks.has(move)).length,
      receiver_applied: true,
    };
    row.ok = true;
  }
  try {
    await Promise.race([run(), fatal, abort]);
  } catch (e) {
    row.ok = false;
    row.error = String(e.message).slice(0, 120);
  } finally {
    finished = true;
    signal.onabort = null;
    worker?.terminate();
    db?.close();
    for (const t of timers) clearTimeout(t);
    for (const s of sockets.values()) s.boot.close();
    row.elapsed_ms = ms(time() - start);
    row.ms = Object.fromEntries(Object.entries(clocks).map(([k, v]) => [k, ms(v - (origin ?? start))]));
    await Promise.all([name, receiver].map((n) => request(indexedDB.deleteDatabase(n))));
  }
}
function stats(values) {
  if (!values.length) return null;
  const v = [...values].sort((a, b) => a - b);
  function q(a, p) {
    const i = (a.length - 1) * p;
    return a[Math.floor(i)] + (a[Math.ceil(i)] - a[Math.floor(i)]) * (i % 1);
  }
  const mid = q(v, 0.5);
  return {
    n: v.length,
    median: ms(mid),
    mad: ms(
      q(
        v.map((x) => Math.abs(x - mid)).sort((a, b) => a - b),
        0.5,
      ),
    ),
    p10: ms(q(v, 0.1)),
    p90: ms(q(v, 0.9)),
    p95: ms(q(v, 0.95)),
  };
}
function summarize() {
  const rows = report.rows.filter((x) => x.block > 0);
  const summary = (report.summary = {});
  let html =
    '<h3>До обновления DOM · мс</h3><table><tr><th>Код</th><th>Успех</th><th>Медиана</th><th>MAD</th><th>P90</th></tr>';
  for (const arm of 'ACB') {
    const all = rows.filter((x) => x.arm === arm),
      good = all.filter((x) => x.ok);
    const v = (summary[arm] = {
      attempts: all.length,
      failures: all.length - good.length,
      timeout: all.filter((x) => x.error === 'timeout').length,
      failure_rate: all.length ? 1 - good.length / all.length : null,
    });
    for (const k of ['T1', 'T2', 'T3', 'T4', 'T5', 'T6', 'T7', 'T8', 'done', 'pull'])
      v[k] = stats(good.map((x) => x.ms[k]));
    for (const k of ['local', 'prepare', 'queue_after_sign', 'first_ok', 'quorum', 'committed', 'dom'])
      v[k] = stats(good.map((x) => x.milestones[k]));
    for (const k of ['elapsed_ms', 'cold_ms', 'amplification', 'hot_bytes'])
      v[k] = stats((k === 'elapsed_ms' ? all : good).map((x) => x[k]));
    html +=
      '<tr><td>' +
      { A: 'A · N1', C: 'A′ · N1', B: 'B · N2' }[arm] +
      '</td><td>' +
      good.length +
      '/' +
      all.length +
      '</td>' +
      ['median', 'mad', 'p90'].map((k) => '<td>' + (v.T8?.[k] ?? '—') + '</td>').join('') +
      '</tr>';
  }
  html += '</table>';
  const pairs = [];
  for (let i = 1; i <= report.params.blocks; i++) {
    const [a, c, b] = [...'ACB'].map((k) => rows.find((r) => r.block === i && r.arm === k && r.ok)?.ms.T8);
    if ([a, b, c].every(Number.isFinite)) pairs.push([c - a, b - a]);
  }
  summary.aa = stats(pairs.map((x) => x[0]));
  summary.ba = stats(pairs.map((x) => x[1]));
  if (pairs.length)
    html +=
      '<p>Медианы парных разностей по полным блокам (' +
      pairs.length +
      '). A′ − A = ' +
      summary.aa.median +
      ' мс. B − A = ' +
      summary.ba.median +
      ' мс.</p>';
  $('out').innerHTML =
    html +
    '<p>Время T8 показано для успешных попыток. Сбои и таймауты входят в знаменатель. Прогрев исключён из таблицы.</p>';
}
const stamp = () => new Date().toISOString();
const hashes = { N1: input.baseline.sha, N2: input.assets.sha, study: input.sha };
const checkpoint = 'network.batch/2.' + hashes.study;
const desc = (p) =>
  ({ clear: 'Без паузы', hold: 'EOSE +' + p.hold + ' мс', deny: 'Отказ 2 из 3', closed: 'CLOSED' })[p.mode];
const tr = (target, cells) => {
  const el = document.createElement('tr');
  for (const value of cells) {
    const td = document.createElement('td');
    td.textContent = value;
    el.append(td);
  }
  $(target).append(el);
  return el;
};
function preview() {
  const list = plans[$('plan').value];
  $('preview').replaceChildren();
  for (const { name, params: p } of list)
    tr('preview', [
      name,
      p.n,
      p.pad,
      p.rate,
      p.jitter,
      p.blocks,
      p.seed,
      desc(p),
      p.delivery === 'page' ? 'Пачка' : 'Поток',
    ]);
  const seconds = list.reduce((s, x) => s + estimate(x.params), 0);
  $('planinfo').textContent =
    totals([], list).planned +
    ' попыток с прогревом · ориентир ' +
    Math.ceil(seconds / 60) +
    ' мин. На телефоне может занять больше времени.';
}
function draw() {
  if (!batch) return;
  const t = (batch.totals = totals(batch.runs, batch.plan));
  $('progress').value = t.finished;
  $('counter').textContent =
    t.finished +
    ' / ' +
    t.planned +
    ' попыток · профилей ' +
    t.completed +
    ' / ' +
    t.profiles +
    ' · прервано ' +
    t.interrupted;
  $('results').hidden = false;
  $('summary').textContent = 'До обновления DOM · медиана, мс';
  $('matrix').replaceChildren();
  batch.comparison = batch.plan.map(({ name, params: p }, i) => {
    const run = batch.runs[i];
    const median = (k) => run?.summary?.[k]?.T8?.median ?? null;
    const failures = run?.rows.filter((x) => !x.ok).length ?? 0;
    const total = run?.rows.length ?? 0;
    const el = tr('matrix', [
      name,
      ...[...'ACB'].map((k) => median(k) ?? '—'),
      total ? failures + '/' + total : '—',
    ]);
    const tag = document.createElement('small');
    tag.textContent = p.n + ' соб. · ' + desc(p);
    el.firstChild.append(tag);
    if (run?.summary?.A?.hot_bytes && run?.summary?.B?.hot_bytes) {
      const size = document.createElement('small');
      size.textContent =
        [run.summary.A.hot_bytes.median, run.summary.B.hot_bytes.median]
          .map((n) => Math.round(n / 1024))
          .join(' → ') + ' КиБ';
      el.firstChild.append(size);
    }
    if (run?.status === 'running') el.dataset.current = '';
    if (failures) el.dataset.failed = '';
    return {
      name,
      status: run?.status ?? 'waiting',
      failures,
      total,
      t8_ms: { N1: median('A'), repeat: median('C'), N2: median('B') },
      pairs: run?.summary?.ba?.n ?? 0,
      delta_ms: run?.summary?.ba?.median ?? null,
      noise_ms: run?.summary?.aa?.median ?? null,
      rx_bytes: run?.summary?.B?.hot_bytes?.median ?? null,
      rx_reference: run?.summary?.A?.hot_bytes?.median ?? null,
      amplification: run?.summary?.B?.amplification?.median ?? null,
    };
  });
}
function persist() {
  if (!batch) return;
  batch.updated = stamp();
  try {
    sessionStorage.setItem(checkpoint, JSON.stringify(batch));
  } catch {
    $('note').textContent = 'Хранилище вкладки недоступно. Скачайте JSON до перезагрузки.';
  }
}
function record() {
  if (batch) {
    draw();
    persist();
  } else $('progress').value = report.rows.length;
}
function buttons(running) {
  for (const id of ['start', 'auto', 'plan']) $(id).disabled = running;
  for (const el of $('settings').elements) el.disabled = running;
  $('cancel').disabled = !running;
  $('save').disabled = !(batch || report);
  $('resume').hidden =
    running ||
    !batch ||
    batch.status === 'complete' ||
    (batch.runs.every((r) => r.status === 'complete') && batch.runs.length === batch.plan.length);
}
function visible(signal) {
  signal.throwIfAborted();
  if (!document.hidden) return Promise.resolve();
  $('state').textContent = 'Пауза · вернитесь во вкладку';
  return new Promise((ok, no) => {
    function end() {
      if (document.hidden && !signal.aborted) return;
      document.removeEventListener('visibilitychange', end);
      signal.removeEventListener('abort', end);
      if (signal.aborted) no(signal.reason);
      else ok();
    }
    document.addEventListener('visibilitychange', end);
    signal.addEventListener('abort', end, { once: true });
  });
}
function makeReport(params) {
  return {
    schema: 'network.study/2',
    created: stamp(),
    params,
    sha256: hashes,
    rows: [],
    interrupted: [],
    status: 'running',
    hidden: false,
    arms: { A: 'N1', C: 'N1', B: 'N2' },
  };
}
async function measure(sc, block, arm, label, signal) {
  const p = report.params;
  for (;;) {
    await visible(signal);
    signal.throwIfAborted();
    const row = { block, arm, started: stamp() };
    $('state').textContent =
      label +
      ' · ' +
      (block ? 'Блок ' + block + ' / ' + p.blocks : 'Прогрев') +
      ' · ' +
      { A: 'N1', C: 'N1′', B: 'N2' }[arm];
    const local = (activeTrial = new AbortController());
    try {
      await trial(p, sc, row, local.signal);
    } finally {
      activeTrial = null;
    }
    if (local.signal.aborted) {
      row.interrupted_by = local.signal.reason;
      report.interrupted.push(row);
      record();
      signal.throwIfAborted();
      await visible(signal);
      await wait(300);
      continue;
    }
    report.rows.push(row);
    summarize();
    record();
    if (!batch) $('counter').textContent = report.rows.length + ' / ' + attempts(p) + ' попыток';
    return;
  }
}
async function run(kind, manual) {
  if (current) return;
  const signal = (current = new AbortController()).signal;
  const single = kind === 'manual';
  let sc, previousKey;
  report = null;
  if (single) batch = null;
  else if (kind !== 'resume') {
    batch = {
      schema: 'network.batch/2',
      created: stamp(),
      kind,
      sha256: hashes,
      plan: plans[kind],
      runs: [],
      previous: [],
      status: 'running',
    };
  } else {
    if (batch.runs.at(-1)?.status !== 'complete' && batch.runs.length) batch.previous.push(batch.runs.pop());
    batch.status = 'running';
    delete batch.error;
    delete batch.ended;
  }
  const list = single ? [{ name: 'Один опыт', params: manual }] : batch.plan;
  $('progress').max = totals([], list).planned;
  $('progress').value = 0;
  for (const k of ['summary', 'out', 'note', 'counter']) $(k).textContent = '';
  $('results').hidden = true;
  $('profiles').open = false;
  $('manual').open = false;
  $('remote').textContent = 'Ожидание истории';
  $('state').textContent = 'Проверка сборок';
  buttons(true);
  try {
    check(
      isSecureContext && navigator.locks && indexedDB,
      'Нужен безопасный контекст с Web Locks. Откройте /study на локальном сервере.',
    );
    for (const key of ['assets', 'baseline'])
      check((await digest(decode(input[key].code))) === input[key].sha, 'Worker hash');
    if (batch) record();
    for (let i = batch?.runs.length ?? 0; i < list.length; i++) {
      signal.throwIfAborted();
      const { name, params: p } = list[i],
        label = (single ? '' : i + 1 + '/' + list.length + ' · ') + name;
      report = makeReport(p);
      if (batch) {
        batch.runs.push(report);
        record();
      }
      $('out').textContent = '';
      await visible(signal);
      // Keep an identical history across adjacent profiles that change only timing.
      if (previousKey !== historyKey(p)) {
        sc = null;
        sc = await scenario(p, signal);
        previousKey = historyKey(p);
      }
      report.history_sha256 = sc.fingerprint;
      for (let b = 0; b <= p.blocks; b++)
        for (const arm of armOrder(p, b)) await measure(sc, b, arm, label, signal);
      report.status = 'complete';
      report.ended = stamp();
      record();
    }
    if (batch) {
      batch.status = 'complete';
      batch.ended = stamp();
      record();
    }
    const failures = batch ? batch.totals.failed : report.rows.filter((r) => !r.ok).length;
    $('state').textContent = 'Готово · сбоев ' + failures + ' · можно скачать JSON';
    if (failures)
      $('note').textContent =
        'Ошибки сохранены в JSON. Первая — ' +
        (batch ? batch.totals.errors[0].error : report.rows.find((r) => !r.ok).error);
  } catch (e) {
    const status = signal.aborted ? 'stopped' : 'failed',
      error = signal.aborted ? 'Остановлено' : String(e.message).slice(0, 160);
    for (const obj of [batch, report])
      if (obj && obj.status !== 'complete') Object.assign(obj, { status, error, ended: stamp() });
    $('state').textContent = error;
    if (batch) record();
  } finally {
    current = null;
    buttons(false);
  }
}
document.addEventListener('visibilitychange', () => {
  if (!current || !document.hidden) return;
  if (report) report.hidden = true;
  activeTrial?.abort('hidden');
  $('state').textContent = 'Пауза · вернитесь во вкладку';
});
$('start').onclick = () => {
  if (!$('settings').reportValidity()) return;
  const p = Object.fromEntries(
    [...new FormData($('settings'))].map(([k, v]) => [k, k === 'mode' || k === 'delivery' ? v : +v]),
  );
  run('manual', p);
};
$('auto').onclick = () => run($('plan').value);
$('plan').onchange = preview;
$('resume').onclick = () => {
  $('plan').value = batch.kind;
  preview();
  run('resume');
};
$('cancel').onclick = () => {
  current?.abort();
  activeTrial?.abort('stop');
};
$('save').onclick = () => {
  const link = document.createElement('a');
  const data = batch || report;
  if (!data) return;
  link.href = URL.createObjectURL(new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' }));
  link.download =
    (batch ? 'network-batch-' + batch.kind : 'network-study-' + report.params.mode) +
    '-' +
    Date.now() +
    '.json';
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
};
function restore() {
  try {
    const saved = JSON.parse(sessionStorage.getItem(checkpoint));
    if (
      !saved ||
      saved.schema !== 'network.batch/2' ||
      !Object.hasOwn(plans, saved.kind) ||
      JSON.stringify(saved.plan) !== JSON.stringify(plans[saved.kind]) ||
      JSON.stringify(saved.sha256) !== JSON.stringify(hashes)
    )
      return;
    batch = saved;
    if (batch.status === 'running') {
      batch.status = 'stopped';
      if (batch.runs.at(-1)?.status === 'running') batch.runs.at(-1).status = 'stopped';
    }
    $('plan').value = batch.kind;
    $('progress').max = totals([], batch.plan).planned;
    draw();
    $('state').textContent =
      batch.status === 'complete'
        ? 'Восстановлен последний отчёт'
        : 'Восстановлена часть серии · можно продолжить';
  } catch {
    batch = null;
  }
}
restore();
preview();
buttons(false);
