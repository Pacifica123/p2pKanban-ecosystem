import { getPublicKey, generateSecretKey, verifyEvent, finalizeEvent } from 'nostr-tools/pure';
import { makeEntry, foldRing, KEYRING, ROAMING, b64url } from '../engine/src/features/ring/protocol';
import {
  newQr,
  qrEncode,
  openMailbox,
  sessionId,
  mailboxEvents,
  confirmCode,
} from '../engine/src/features/ring/rendezvous';
import { openRoamingEvent, sealRoamingEvent, deriveBoardTag } from '../engine/src/features/roaming/codec';
import { applyRoamingEvents, EMPTY_ROAMING_APPLY_STATE } from '../engine/src/features/roaming/merge';
const uid = () => crypto.randomUUID(),
  rand = (n) => crypto.getRandomValues(new Uint8Array(n)),
  now = () => Math.floor(Date.now() / 1000);
export function fixture(report = () => {}, urls = ['wss://a.invalid', 'wss://b.invalid']) {
  const sec = generateSecretKey(),
    pub = getPublicKey(sec);
  const device = { publicKey: pub, name: 'Web fixture', kind: 'web', role: 'admin' };
  const genesis = makeEntry(
    sec,
    { type: 'genesis', parents: [], nonce: b64url(rand(16)), device, relays: { urls, minAcks: 2 } },
    now(),
  );
  const accountId = genesis.id;
  let { qr, secret } = newQr('invite', pub, 'Web fixture', 'web', urls, now(), rand);
  let session = sessionId(secret);
  const key = rand(32),
    boardId = uid(),
    workspaceId = uid(),
    col = uid(),
    col2 = uid(),
    cardId = uid(),
    tag = deriveBoardTag(key, boardId),
    at = new Date().toISOString();
  const items = [
    { kind: 'space', id: workspaceId, name: 'Лаборатория', updatedBy: pub, deleted: false, rev: 1 },
    {
      kind: 'board',
      id: boardId,
      spaceId: workspaceId,
      name: 'Общая доска',
      updatedBy: pub,
      deleted: false,
      rev: 1,
      roaming: { protocol: ROAMING, boardKey: b64url(key), epoch: 1 },
    },
  ];
  const card = {
    id: cardId,
    title: 'От узла',
    priority: null,
    boardId,
    columnId: col,
    position: 1024,
    isArchived: false,
    createdAt: at,
    updatedAt: at,
  };
  const goal = {
    schemaVersion: 6,
    workspaceId,
    board: {
      id: boardId,
      name: 'Общая доска',
      workspaceId,
      boardType: 'kanban',
      isArchived: false,
      createdAt: at,
      updatedAt: at,
    },
    columns: [
      { id: col, boardId, name: 'Планы', position: 1024 },
      { id: col2, boardId, name: 'Готово', position: 2048 },
    ],
    cards: [card],
    checklistsByCardId: {},
    cachedAt: at,
  };
  const fact = {
    eventId: uid(),
    entityId: cardId,
    boardId,
    workspaceId,
    capabilityEpoch: 1,
    protocolVersion: ROAMING,
    replicaId: uid(),
    replicaSeq: 1,
    logicalClock: 1,
    entityType: 'card',
    operation: 'card.put',
    fieldMask: ['*'],
    payload: { card },
    occurredAt: at,
  };
  const event = {
    ...fact,
    eventId: uid(),
    entityId: boardId,
    replicaSeq: 2,
    logicalClock: 2,
    entityType: 'board',
    operation: 'board.recovery/1',
    payload: { goal, facts: [fact] },
  };
  const wire = (suffix, content, sk = sec, created_at = now()) =>
    finalizeEvent({ created_at, kind: 1979, tags: [['d', tag + suffix]], content }, sk);
  const page = wire('.r1.p', sealRoamingEvent(event, key, tag, rand(24)));
  const head = wire('.r1', JSON.stringify({ v: 1, ids: [page.id] }));
  const fake = wire(
    '',
    sealRoamingEvent(
      { ...fact, eventId: uid(), logicalClock: 990, payload: { card: { ...card, title: 'НЕТ ДОСТУПА' } } },
      key,
      tag,
      rand(24),
    ),
    generateSecretKey(),
  );
  const events = [page, head, fake],
    replies = [],
    rx = [];
  let joined = '',
    delay = 0,
    signal,
    refuse = false;
  class Socket {
    constructor(url) {
      if (!urls.includes(url)) throw Error('Unexpected endpoint');
      this.index = urls.indexOf(url);
      queueMicrotask(() => this.onopen?.());
    }
    close() {
      this.closed = true;
    }
    send(raw) {
      const [type, m, f] = JSON.parse(raw);
      const emit = (frame) =>
        queueMicrotask(() => {
          if (!this.closed) this.onmessage?.({ data: JSON.stringify(frame) });
        });
      if (type === 'CLOSE') return;
      if (type === 'REQ') {
        const matches = (e) =>
          f.kinds.includes(e.kind) &&
          (!f.ids || f.ids.includes(e.id)) &&
          (!f.authors || f.authors.includes(e.pubkey)) &&
          (!f.until || e.created_at <= f.until) &&
          (!f.since || e.created_at >= f.since) &&
          Object.keys(f)
            .filter((k) => k[0] === '#')
            .every((k) => e.tags.some((t) => t[0] === k.slice(1) && f[k].includes(t[1])));
        for (const e of events.filter(matches).slice(0, f.limit ?? 1000)) emit(['EVENT', m, e]);
        if (this.index === 1 && f['#d']?.[0] === tag && delay) {
          const ms = delay;
          delay = 0;
          signal();
          report('wait');
          setTimeout(() => {
            report('eose');
            emit(['EOSE', m]);
          }, ms);
        } else emit(['EOSE', m]);
        return;
      }
      if (type !== 'EVENT' || !verifyEvent(m)) throw Error('bad signature');
      if (refuse && this.index === 1) {
        emit(['OK', m.id, false, 'denied']);
        return;
      }
      const fresh = !events.some((e) => e.id === m.id);
      if (fresh) events.push(m);
      if (m.kind === 1991) {
        const hello = openMailbox([m], secret)[0]?.message;
        if (hello?.type === 'hello' && !joined) {
          joined = m.pubkey;
          const add = makeEntry(
            sec,
            {
              type: 'add',
              accountId,
              parents: [accountId],
              via: 'rendezvous',
              device: { ...hello.device, role: 'member' },
            },
            now(),
          );
          const entries = [genesis, add],
            state = foldRing(entries, accountId);
          if (state.members.length !== 2) throw Error('ring');
          events.push(
            ...mailboxEvents(
              sec,
              secret,
              {
                type: 'welcome',
                sessionId: session,
                accountId,
                entries,
                keyring: { protocol: KEYRING, accountId, ringHeads: state.heads, items },
              },
              now(),
              qr.x,
              rand,
            ),
          );
        }
      }
      if (m.kind === 1979 && m.pubkey === joined) {
        const update = openRoamingEvent(m.content, key, tag);
        if (fresh) replies.push(update);
        const r = applyRoamingEvents(goal, EMPTY_ROAMING_APPLY_STATE, replies);
        const received = r.snapshot.cards[0];
        if (
          r.snapshot.cards.length !== 1 ||
          received.id !== cardId ||
          received.title !== card.title ||
          ![col, col2].includes(received.columnId)
        )
          throw Error('unexpected receiver state');
        const moved = received.columnId === col2;
        rx.push({ at: performance.now(), relay: this.index, moved, wire: m.id });
        report('rx', moved);
      }
      emit(['OK', m.id, true, '']);
    }
  }
  return {
    Socket,
    get invite() {
      return qrEncode(qr);
    },
    sponsor: pub,
    get author() {
      return joined;
    },
    resetMailbox() {
      events.splice(3);
      joined = '';
      ({ qr, secret } = newQr('invite', pub, 'Web fixture', 'web', urls, now(), rand));
      session = sessionId(secret);
    },
    boardId,
    cardId,
    col,
    col2,
    rx,
    goal,
    fact,
    wire,
    tag,
    key,
    hold(ms) {
      delay = ms;
      return new Promise((ok) => (signal = ok));
    },
    deny(v) {
      refuse = v;
    },
  };
}
