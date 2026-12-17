import { recoveryCases } from './recoveryCases';
import { transportCases } from './transportCases';
import { fixture } from './peer';
import { replay } from './replay';
import { run } from '../engine/src/core';
import { bindIO, io } from '../engine/src/io';
import { verifyEvent } from 'nostr-tools/pure';
import { sealRoamingEvent, openRoamingEvent } from '../engine/src/features/roaming/codec';
import {
  mergeJournal,
  projectJournal,
  loadJournal,
  saveJournal,
} from '../engine/src/features/roaming/journal';
if (!crypto.randomUUID)
  crypto.randomUUID = () => {
    const b = crypto.getRandomValues(new Uint8Array(16));
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    return Array.from(
      b,
      (v, i) => ([4, 6, 8, 10].includes(i) ? '-' : '') + v.toString(16).padStart(2, '0'),
    ).join('');
  };
const clock = () => performance.now(),
  ms = (n) => Math.round(n * 100) / 100;
const check = (condition, msg) => {
  if (!condition) throw Error(msg);
};
const utf8 = new TextEncoder();
async function transfer(bytes, url) {
  if (url) {
    if (url !== self.location.origin + '/echo') throw Error('origin');
    const response = await fetch(url, {
      method: 'POST',
      body: bytes,
      headers: { 'X-Lab': 'echo' },
      redirect: 'error',
      credentials: 'omit',
    });
    check(response.ok, 'HTTP');
    return new Uint8Array(await response.arrayBuffer());
  }
  const { port1: a, port2: b } = new MessageChannel();
  try {
    return await new Promise((resolve) => {
      b.onmessage = (e) => b.postMessage(e.data);
      a.onmessage = (e) => resolve(e.data);
      a.postMessage(bytes);
    });
  } finally {
    a.close();
    b.close();
  }
}
async function raw(url, large) {
  const rows = [];
  for (const n of [1024, 65536, 1048576, ...(large ? [10485760] : [])]) {
    const payload = new Uint8Array(n);
    for (let i = 0; i < n; i++) payload[i] = (i * 31 + 17) & 255;
    const t = clock(),
      out = await transfer(payload, url),
      elapsed = ms(clock() - t);
    check(out.length === n && out.every((b, i) => b === payload[i]), 'L1 bytes');
    rows.push({ bytes_each_way: n, rtt_ms: elapsed });
  }
  return { route: url ? 'HTTP loopback' : 'MessageChannel', rows };
}
function records(peer, n) {
  return Array.from({ length: n }, (_, i) => ({
    ...peer.fact,
    logicalClock: i + 2,
    replicaSeq: i + 2,
    eventId: crypto.randomUUID(),
    fieldMask: ['title'],
    payload: { card: { ...peer.fact.payload.card, title: 'Правка ' + (i + 1) } },
  }));
}
async function json(peer, n, url) {
  const list = records(peer, n);
  const start = clock(),
    text = JSON.stringify(list),
    data = utf8.encode(text),
    a = clock();
  const out = await transfer(data, url),
    b = clock(),
    copy = JSON.parse(new TextDecoder().decode(out)),
    end = clock();
  check(JSON.stringify(copy) === text, 'L2 JSON');
  return {
    route: url ? 'HTTP loopback' : 'MessageChannel',
    count: n,
    bytes: data.length,
    encode_ms: ms(a - start),
    rtt_ms: ms(b - a),
    decode_ms: ms(end - b),
  };
}
function signed(peer, n) {
  const { key, tag, wire } = peer,
    list = records(peer, n);
  const t = clock(),
    encrypted = list.map((e) => sealRoamingEvent(e, key, tag, crypto.getRandomValues(new Uint8Array(24)))),
    a = clock();
  const signed = encrypted.map((x) => wire('', x)),
    b = clock();
  const frame = JSON.stringify(signed);
  const copy = JSON.parse(frame),
    c = clock();
  check(
    copy.every((v) => verifyEvent(v)),
    'L3 signature',
  );
  const d = clock(),
    opened = copy.map((e) => openRoamingEvent(e.content, key, tag)),
    end = clock();
  check(JSON.stringify(opened) === JSON.stringify(list), 'L3 content');
  check(!verifyEvent({ ...JSON.parse(frame)[0], content: 'tampered' }), 'L3 tamper');
  let denied = false;
  try {
    openRoamingEvent(encrypted[0], new Uint8Array(32), tag);
  } catch {
    denied = true;
  }
  check(denied, 'L3 wrong key');
  return {
    count: n,
    plain_bytes: utf8.encode(JSON.stringify(list)).length,
    wire_json_bytes: utf8.encode(frame).length,
    seal_ms: ms(a - t),
    sign_ms: ms(b - a),
    verify_ms: ms(d - c),
    decrypt_ms: ms(end - d),
    tamper_rejected: true,
    wrong_key_rejected: true,
  };
}
async function history(peer, n) {
  const list = records(peer, n),
    cap = { boardId: crypto.randomUUID(), capabilityEpoch: 1 };
  const start = clock();
  const original = await loadJournal(cap, peer.goal);
  const merged = mergeJournal(original, [...list.slice().reverse(), ...list]);
  const a = clock();
  await saveJournal(cap.boardId, merged);
  const loaded = await loadJournal(cap, null),
    b = clock();
  const state = projectJournal(loaded),
    end = clock();
  check(
    loaded.events.length === n &&
      state.snapshot.cards.length === 1 &&
      state.snapshot.cards[0].title === 'Правка ' + n,
    'L4 late/duplicate',
  );
  return {
    received: n * 2,
    unique: n,
    merge_ms: ms(a - start),
    memory_roundtrip_ms: ms(b - a),
    projection_ms: ms(end - b),
    last_wins: true,
  };
}
async function contention() {
  let eose;
  const peer = fixture((type) => {
    if (type === 'eose') eose = clock();
  });
  const restore = bindIO({ ...io, connect: (u) => new peer.Socket(u) });
  try {
    const id = peer.boardId,
      call = (action, data = {}) => run({ id, action, ...data });
    await call('boot');
    await call('hello', { text: peer.invite, name: 'N0' });
    check((await call('poll')).step === 'done', 'L5 welcome');
    const proof = await call('sync');
    check(proof.match && (await call('view')).s.cards[0].title === 'От узла', 'L5 recovery or author');
    const trials = [];
    for (const delay of [0, 1200]) {
      const offset = peer.rx.length;
      let pulling;
      if (delay) {
        const waiting = peer.hold(delay);
        pulling = call('sync');
        await Promise.race([
          waiting,
          pulling.then(() => {
            throw Error('L5 missing wait');
          }),
        ]);
      }
      const columnId = delay ? peer.col : peer.col2,
        start = clock();
      await call('edit', { kind: 'card.move', cardId: peer.cardId, input: { columnId } });
      const committed = clock();
      await Promise.all([call('send'), pulling]);
      const batch = peer.rx.slice(offset),
        view = await call('view');
      check(
        view.pending === 0 &&
          view.s.cards[0].columnId === columnId &&
          new Set(batch.map((x) => x.relay)).size === 2 &&
          batch.every((x) => x.moved === !delay),
        'L5 delivery',
      );
      trials.push({
        hold_ms: delay,
        commit_ms: ms(committed - start),
        first_rx_ms: ms(batch[0].at - start),
        eose_ms: delay ? ms(eose - start) : null,
        before_eose: delay ? batch[0].at < eose : null,
        applied: true,
      });
    }
    peer.deny(true);
    await call('edit', { kind: 'card.move', cardId: peer.cardId, input: { columnId: peer.col2 } });
    let rejected = false;
    try {
      await call('send');
    } catch {
      rejected = true;
    }
    check(rejected && (await call('view')).pending === 1, 'L5 quorum');
    const wire = peer.rx.at(-1).wire;
    peer.deny(false);
    await call('send');
    check((await call('view')).pending === 0 && peer.rx.at(-1).wire === wire, 'L5 retry');
    return {
      transport: await transportCases(peer),
      recovery: await recoveryCases(peer),
      trials,
      retry_same_wire: true,
      quorum: 2,
      recovery_verified: true,
    };
  } finally {
    restore();
  }
}
async function suite({ n = 250, url = null }, emit) {
  check([100, 250, 1251].includes(n), 'size');
  const peer = fixture();
  const tests = [
    replay,
    () => raw(url, n === 1251),
    () => json(peer, n, url),
    () => signed(peer, 100),
    () => history(peer, n),
    contention,
  ];
  for (const [level, test] of tests.entries()) {
    emit({ level, status: 'running' });
    const start = clock();
    try {
      const data = await test();
      emit({ level, status: 'pass', ms: ms(clock() - start), data });
    } catch (e) {
      emit({ level, status: 'fail', error: String(e.message).slice(0, 120) });
      throw e;
    }
  }
}
globalThis.networkSuite = suite;
if (typeof self !== 'undefined' && typeof self.postMessage === 'function') {
  self.onmessage = async (e) => {
    try {
      await suite(e.data, (row) => self.postMessage(row));
      self.postMessage({ done: true });
    } catch {
      self.postMessage({ done: true, failed: true });
    }
  };
}
