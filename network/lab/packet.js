import { finalizeEvent, getPublicKey, verifyEvent } from 'nostr-tools/pure';
import { sha256 } from '@noble/hashes/sha2.js';
import { hmac } from '@noble/hashes/hmac.js';
import {
  deriveBoardTag,
  sealRoamingEvent,
  openRoamingEvent,
  roamingBase64,
} from '../engine/src/features/roaming/codec';
import { applyRoamingEvents, EMPTY_ROAMING_APPLY_STATE } from '../engine/src/features/roaming/merge';
import { ROAMING_PROTOCOL_VERSION } from '../engine/src/features/roaming/types';
const utf = (s) => new TextEncoder().encode(s);
const random = (n) => crypto.getRandomValues(new Uint8Array(n));
const id = () => roamingBase64.encode(random(16));
export const makeCode = id;
const ensure = (value) => {
  if (!value) throw Error('invalid');
};
export function pair(code) {
  ensure(/^[a-zA-Z0-9_-]{22}$/.test(code));
  const token = roamingBase64.decode(code);
  ensure(token.length === 16 && roamingBase64.encode(token) === code);
  const derive = (purpose) => hmac(sha256, token, utf('p2pk-field/1/' + purpose));
  const key = derive('key'),
    boardId = roamingBase64.encode(derive('board')),
    tag = deriveBoardTag(key, boardId);
  const session = roamingBase64.encode(derive('report')).slice(0, 12);
  const sk = { move: derive('move'), receipt: derive('receipt') };
  const authors = { move: getPublicKey(sk.move), receipt: getPublicKey(sk.receipt) };
  const card = {
    id: 'demo',
    boardId,
    title: 'Тестовая карточка',
    columnId: 'todo',
    isArchived: false,
    position: 1,
  };
  const base = {
    board: { id: boardId },
    columns: [{ id: 'todo' }, { id: 'done' }],
    cards: [card],
    checklistsByCardId: {},
  };
  function sign(role, payload) {
    const created_at = Math.floor(Date.now() / 1000);
    const event = {
      protocolVersion: ROAMING_PROTOCOL_VERSION,
      eventId: id(),
      boardId,
      workspaceId: 'lab',
      capabilityEpoch: 1,
      replicaId: role,
      replicaSeq: 1,
      logicalClock: 1,
      entityType: role === 'move' ? 'card' : 'board',
      entityId: role === 'move' ? card.id : boardId,
      operation: role === 'move' ? 'card.put' : 'board.activity',
      fieldMask: role === 'move' ? ['columnId'] : [],
      occurredAt: new Date().toISOString(),
      payload,
    };
    return finalizeEvent(
      {
        kind: 1979,
        created_at,
        tags: [
          ['d', tag],
          ['t', 'p2pkanban-roaming'],
          ['v', '1'],
          ['expiration', String(created_at + 600)],
        ],
        content: sealRoamingEvent(event, key, tag, random(24)),
      },
      sk[role],
    );
  }
  function decode(e, role) {
    ensure(
      e &&
        e.kind === 1979 &&
        e.pubkey === authors[role] &&
        typeof e.content === 'string' &&
        e.content.length <= 12000,
    );
    ensure(Array.isArray(e.tags) && e.tags.some((t) => t[0] === 'd' && t[1] === tag) && verifyEvent(e));
    const op = openRoamingEvent(e.content, key, tag);
    ensure(
      op.boardId === boardId &&
        op.workspaceId === 'lab' &&
        op.capabilityEpoch === 1 &&
        op.replicaId === role,
    );
    return op;
  }
  return {
    session,
    tag,
    authors,
    marker: (wire) => roamingBase64.encode(hmac(sha256, derive('comparison'), utf(wire))).slice(0, 16),
    move: (pad) => sign('move', { card: { ...card, columnId: 'done' }, pad: 'x'.repeat(pad) }),
    receipt: (wire) => sign('receipt', { wire }),
    accept(e) {
      const op = decode(e, 'move');
      ensure(
        op.operation === 'card.put' &&
          op.entityType === 'card' &&
          op.entityId === card.id &&
          op.payload.card.title === card.title &&
          op.payload.card.columnId === 'done' &&
          Array.isArray(op.fieldMask) &&
          op.fieldMask.length === 1 &&
          op.fieldMask[0] === 'columnId',
      );
      const result = applyRoamingEvents(base, EMPTY_ROAMING_APPLY_STATE, [op]);
      ensure(result.applied === 1 && result.snapshot.cards[0].columnId === 'done');
    },
    confirm(e, wire) {
      const op = decode(e, 'receipt');
      ensure(
        op.operation === 'board.activity' &&
          op.entityType === 'board' &&
          op.entityId === boardId &&
          op.payload.wire === wire,
      );
    },
  };
}
