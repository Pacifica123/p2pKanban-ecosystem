// Adapted from Dot r107. Signed, two loopback relays. Missing causal data must stay different.
import AsyncStorage from '@react-native-async-storage/async-storage';
import { getPublicKey, finalizeEvent } from 'nostr-tools/pure';
import { deriveBoardTag, roamingBase64, sealRoamingEvent } from './codec';
import { recoverFromWriters, recoveryDigest } from './recovery';
import { loadJournal, saveJournal, projectJournal, mergeJournal } from './journal';
import { defaultBoardAppearance } from '../appearance/boardTheme';
import { LOCAL_SCHEMA_VERSION, type LocalBoardSnapshot } from '../localFirst/model';
import { ROAMING_PROTOCOL_VERSION, type RoamingCapability, type RoamingBoardEvent } from './types';
jest.mock('@react-native-async-storage/async-storage', () =>
  require('@react-native-async-storage/async-storage/jest/async-storage-mock'),
);
jest.mock('expo-crypto', () => ({
  randomUUID: () => require('crypto').randomUUID(),
  getRandomBytes: (n: number) => new Uint8Array(require('crypto').randomBytes(n)),
}));
jest.mock('../../shared/storage/storage', () => ({ sessionStorageKey: (x: string) => 'matrix/' + x }));
jest.mock('../ring/writers', () => ({ ringWriters: async () => new Set<string>() }));
jest.mock('./storage', () => ({
  loadRoamingCapability: async () => mockCap,
  getOrCreateRoamingDeviceSecret: async () => mockLocalSecret,
}));
const crypto = require('crypto');
const WS = require('ws');
const id = (n: number) => '00000000-0000-4000-8000-' + n.toString(16).padStart(12, '0');
const boardId = id(1),
  workspaceId = id(2),
  replicaId = id(3),
  at = '2026-12-01T00:00:00Z';
const key = new Uint8Array(32).fill(1),
  writer = new Uint8Array(32).fill(3),
  mockLocalSecret = new Uint8Array(32).fill(2);
const boardTag = deriveBoardTag(key, boardId);
const author = getPublicKey(writer);
let mockCap: RoamingCapability;
let stores: any[][] = [[], []];
let servers: any[] = [];
let clients = new Set<any>();
let realSocket = globalThis.WebSocket;
const column = (n: number, name: string, pos: number) => ({
  id: id(n),
  boardId,
  name,
  position: pos,
  createdAt: at,
  updatedAt: at,
});
const card = (n: number, col: number, title = 'card-' + n) => ({
  id: id(n),
  boardId,
  columnId: id(col),
  parentCardId: null,
  title,
  description: '',
  priority: null,
  position: n * 100,
  isArchived: false,
  createdAt: at,
  updatedAt: at,
  startAt: null,
  dueAt: null,
});
const seed: LocalBoardSnapshot = {
  schemaVersion: LOCAL_SCHEMA_VERSION,
  workspaceId,
  board: {
    id: boardId,
    workspaceId,
    name: 'Releases',
    boardType: 'kanban',
    isArchived: false,
    createdAt: at,
    updatedAt: at,
  },
  columns: [column(10, 'Todo', 100), column(11, 'Doing', 200), column(12, 'Done', 300)],
  cards: [card(20, 10), card(21, 10), card(22, 11), card(23, 11)],
  checklistsByCardId: {},
  appearance: defaultBoardAppearance(boardId),
  cachedAt: at,
  lastServerRefreshAt: null,
  checklistsHydratedAt: at,
};
const clone = <T>(v: T): T => JSON.parse(JSON.stringify(v));
let counter = 1000;
function event(
  seq: number,
  entityId: string,
  operation: string,
  payload: any,
  mask: string[] = ['*'],
  clock = seq,
  rep = replicaId,
): RoamingBoardEvent {
  return {
    protocolVersion: ROAMING_PROTOCOL_VERSION,
    eventId: id(counter++),
    workspaceId,
    boardId,
    capabilityEpoch: 2,
    replicaId: rep,
    replicaSeq: seq,
    logicalClock: clock,
    entityType: operation.startsWith('board.') ? 'board' : 'card',
    entityId,
    operation: operation as any,
    fieldMask: mask,
    payload,
    occurredAt: at,
  };
}
function signed(
  goal: LocalBoardSnapshot,
  facts: RoamingBoardEvent[],
  seq = 99,
  when = 1800000000,
  secret = writer,
  rep = replicaId,
) {
  const structure = {
    version: 1,
    revision: seq,
    removed: seed.columns.filter((c) => !goal.columns.some((other) => other.id === c.id)).map((c) => c.id),
  };
  const b = event(seq, boardId, 'board.recovery/1', { goal, facts, structure }, [], 1, rep);
  const content = sealRoamingEvent(b, key, boardTag, new Uint8Array(crypto.randomBytes(24)));
  const chunks = [
    content.slice(0, Math.floor(content.length / 2)),
    content.slice(Math.floor(content.length / 2)),
  ];
  const pages = chunks.map((c) =>
    finalizeEvent({ kind: 1979, created_at: when, tags: [['d', boardTag + '.r1.p']], content: c }, secret),
  );
  const head = finalizeEvent(
    {
      kind: 1979,
      created_at: when,
      tags: [['d', boardTag + '.r1']],
      content: JSON.stringify({ v: 1, ids: pages.map((p) => p.id) }),
    },
    secret,
  );
  return { head, pages, all: [head, ...pages] };
}
async function setupServer(i: number) {
  const server = new WS.WebSocketServer({ host: '127.0.0.1', port: 0 });
  servers.push(server);
  await new Promise<void>((ok, fail) => {
    server.once('listening', ok);
    server.once('error', fail);
  });
  server.on('connection', (ws: any) => {
    clients.add(ws);
    ws.on('close', () => clients.delete(ws));
    ws.on('message', (raw: any) => {
      const [action, sub, f] = JSON.parse(raw.toString());
      if (action !== 'REQ') return;
      const list = stores[i]!.filter(
        (e) =>
          (!f.ids || f.ids.includes(e.id)) &&
          (!f.kinds || f.kinds.includes(e.kind)) &&
          (!f.authors || f.authors.includes(e.pubkey)) &&
          (!f['#d'] || e.tags.some((t: any) => t[0] === 'd' && f['#d'].includes(t[1]))),
      ).sort((a, b) => b.created_at - a.created_at || b.id.localeCompare(a.id));
      for (const e of list.slice(0, f.limit || 100)) ws.send(JSON.stringify(['EVENT', sub, e]));
      ws.send(JSON.stringify(['EOSE', sub]));
    });
  });
  return 'ws://127.0.0.1:' + server.address().port;
}
beforeAll(async () => {
  globalThis.WebSocket = WS;
  const relays = await Promise.all([setupServer(0), setupServer(1)]);
  mockCap = {
    formatVersion: 1,
    protocolVersion: ROAMING_PROTOCOL_VERSION,
    workspaceId,
    boardId,
    boardKey: roamingBase64.encode(key),
    boardTag,
    capabilityEpoch: 2,
    canWrite: true,
    writerPublicKeys: [author],
    relays,
    eventKind: 1979,
    minimumRelayAcks: 2,
    provisionedAt: at,
  };
});
afterAll(async () => {
  globalThis.WebSocket = realSocket;
  for (const c of clients) c.terminate();
  await Promise.all(servers.map((s) => new Promise((r) => s.close(r))));
});

function scenario(kind: string) {
  const goal = clone(seed);
  let facts = seed.cards.map((c, i) => event(i + 1, c.id, 'card.put', { card: c }));
  if (kind === 'late-column' || kind === 'late-no-move-fact') {
    goal.columns.push(column(13, 'Stale', 400));
    goal.cards[0] = { ...goal.cards[0]!, columnId: id(13), position: 55 };
    goal.cards.push(card(24, 13, 'new'));
    if (kind === 'late-column')
      facts.push(event(5, id(20), 'card.put', { card: goal.cards[0] }, ['columnId', 'position']));
    facts.push(event(6, id(24), 'card.put', { card: goal.cards[4] }));
  } else if (kind === 'rename-column') goal.columns[0] = { ...goal.columns[0]!, name: 'Renamed' };
  else if (kind === 'reorder-column') goal.columns[0] = { ...goal.columns[0]!, position: 700 };
  else if (kind === 'delete-empty-column') goal.columns = goal.columns.filter((c) => c.id !== id(12));
  else if (kind === 'rename-board') goal.board = { ...goal.board, name: 'Renamed board' };
  else if (kind === 'edit-delete-archive') {
    goal.cards[0] = { ...goal.cards[0]!, title: 'new title' };
    goal.cards[1] = { ...goal.cards[1]!, isArchived: true };
    goal.cards = goal.cards.filter((c) => c.id !== id(23));
    facts.push(
      event(5, id(20), 'card.put', { card: goal.cards[0] }, ['title']),
      event(6, id(21), 'card.put', { card: goal.cards[1] }, ['isArchived']),
      event(7, id(23), 'card.delete', {}, ['__lifecycle']),
    );
  }
  return { goal, facts };
}
function seedStore(bundle: ReturnType<typeof signed>, mode: string) {
  stores = [[], []];
  if (mode === 'both') {
    stores = [bundle.all, bundle.all];
  }
  if (mode === 'split') {
    stores = [
      [bundle.head, bundle.pages[0]],
      [bundle.head, bundle.pages[1]],
    ];
  }
  if (mode === 'one-empty') {
    stores = [bundle.all, []];
  }
  if (mode === 'gap') {
    stores = [[bundle.head, bundle.pages[0]], [bundle.head]];
  }
  if (mode === 'head-absent') {
    stores = [bundle.pages, bundle.pages];
  }
  if (mode === 'tampered') {
    stores = [[bundle.head, bundle.pages[0], { ...bundle.pages[1], content: 'tamper' }], [bundle.head]];
  }
}
const cases = [
  'late-column',
  'late-no-move-fact',
  'rename-column',
  'reorder-column',
  'delete-empty-column',
  'rename-board',
  'edit-delete-archive',
];
const matrix = cases.flatMap((kind) =>
  ['warm', 'cold'].flatMap((temp) =>
    ['both', 'split', 'one-empty', 'gap', 'head-absent', 'tampered'].map((mode) => ({ kind, temp, mode })),
  ),
);
test.each(matrix)(
  '$kind / $temp / $mode',
  async ({ kind, temp, mode }) => {
    await AsyncStorage.clear();
    const { goal, facts } = scenario(kind);
    const bundle = signed(goal, facts);
    seedStore(bundle, mode);
    const current = temp === 'warm' ? clone(seed) : null;
    await saveJournal(boardId, await loadJournal(mockCap, current));
    const before = await loadJournal(mockCap, current);
    let result: any, error: string | undefined;
    try {
      result = await recoverFromWriters(mockCap, current);
    } catch (e) {
      error = String(e);
    }
    const after = await loadJournal(mockCap, null),
      v = projectJournal(after).snapshot;
    const equal = !!v && recoveryDigest(v) === recoveryDigest(goal);
    const safe = JSON.stringify(before) === JSON.stringify(after);
    const wantRead = ['both', 'split', 'one-empty'].includes(mode);
    const wantMatch = wantRead && kind !== 'late-no-move-fact';
    expect(!!result).toBe(wantRead);
    if (!wantRead) expect(safe).toBe(true);
    else {
      expect(equal).toBe(wantMatch);
      const reopened = projectJournal(await loadJournal(mockCap, null)).snapshot!;
      expect(recoveryDigest(reopened)).toBe(recoveryDigest(v!));
    }
  },
  10000,
);
test('per-author lookup survives 16 newer outsiders', async () => {
  await AsyncStorage.clear();
  const { goal, facts } = scenario('late-column');
  const b = signed(goal, facts);
  const outsider = new Uint8Array(32).fill(4);
  const spam = Array.from({ length: 16 }, (_, i) =>
    finalizeEvent(
      { kind: 1979, created_at: 1800000010 + i, tags: [['d', boardTag + '.r1']], content: '{}' },
      outsider,
    ),
  );
  stores = [
    [...b.all, ...spam],
    [...b.all, ...spam],
  ];
  await saveJournal(boardId, await loadJournal(mockCap, seed));
  const ok = await recoverFromWriters(mockCap, seed);
  expect(ok.targets).toEqual([recoveryDigest(goal)]);
  expect(recoveryDigest(projectJournal(await loadJournal(mockCap, null)).snapshot!)).toBe(
    recoveryDigest(goal),
  );
});
test('target phenotype: warm 3 columns/4 cards, both relays show only older head; later newest head becomes visible', async () => {
  await AsyncStorage.clear();
  // Both bundles use the same original birth events, not synthetic collisions.
  const { goal, facts } = scenario('late-column');
  const old = signed(seed, facts.slice(0, 4), 50, 1800000000);
  const newest = signed(goal, facts, 99, 1800000030);
  stores = [old.all, old.all];
  await saveJournal(boardId, await loadJournal(mockCap, seed));
  let res = await recoverFromWriters(mockCap, seed);
  let j = await loadJournal(mockCap, null),
    v = projectJournal(j).snapshot!;
  const oldMatch = res.targets.every((t) => t === recoveryDigest(v));
  expect([v.columns.length, v.cards.length]).toEqual([3, 4]);
  expect(oldMatch).toBe(true);
  expect(res.incomplete).toBe(false);
  expect(recoveryDigest(v)).not.toBe(recoveryDigest(goal));
  // A restart / repeat read cannot invent a newer head.
  res = await recoverFromWriters(mockCap, null);
  expect(res.targets).toEqual([recoveryDigest(seed)]);
  expect(await loadJournal(mockCap, null)).toEqual(j);
  // Second relay catches up; first remains stale. Reading both must select newer head.
  stores = [old.all, newest.all];
  res = await recoverFromWriters(mockCap, null);
  j = await loadJournal(mockCap, null);
  v = projectJournal(j).snapshot!;
  expect(res.targets).toEqual([recoveryDigest(goal)]);
  expect([v.columns.length, v.cards.length]).toEqual([4, 5]);
  expect(recoveryDigest(v)).toBe(recoveryDigest(goal));
  // Reappearance of old head only: never regress. Current code returns failure for non-increasing seq, not silent rollback.
  stores = [old.all, old.all];
  await expect(recoverFromWriters(mockCap, null)).rejects.toThrow();
  expect(await loadJournal(mockCap, null)).toEqual(j);
});
test.each(['complete', 'partial-second-author', 'newest-incomplete'])('multiple heads / %s', async (mode) => {
  await AsyncStorage.clear();
  const goalA = clone(seed),
    goalB = clone(seed);
  goalA.cards[0] = { ...goalA.cards[0]!, title: 'A-title' };
  goalB.cards[1] = { ...goalB.cards[1]!, columnId: id(11), position: 777 };
  const aFact = event(10, id(20), 'card.put', { card: goalA.cards[0] }, ['title']);
  const secretB = new Uint8Array(32).fill(5),
    repB = id(99),
    authorB = getPublicKey(secretB);
  const bFact = event(12, id(21), 'card.put', { card: goalB.cards[1] }, ['columnId', 'position'], 12, repB);
  const a = signed(goalA, [aFact], 50, 1800000001),
    b = signed(goalB, [bFact], 60, 1800000002, secretB, repB);
  const cap0 = mockCap;
  mockCap = { ...mockCap, writerPublicKeys: [author, authorB] };
  try {
    await saveJournal(boardId, await loadJournal(mockCap, seed));
    if (mode === 'newest-incomplete') {
      const newer = signed(goalA, [aFact], 55, 1800000005);
      stores = [
        [...a.all, newer.head, newer.pages[0]],
        [...a.all, newer.head],
      ];
      let err = false;
      try {
        await recoverFromWriters(mockCap, seed);
      } catch {
        err = true;
      }
      expect(err).toBe(true);
      expect((await loadJournal(mockCap, null)).events).toHaveLength(0);
      return;
    }
    stores =
      mode === 'complete'
        ? [
            [...a.all, ...b.all],
            [...a.all, ...b.all],
          ]
        : [
            [...a.all, b.head, b.pages[0]],
            [...a.all, b.head],
          ];
    const r = await recoverFromWriters(mockCap, seed);
    const j = await loadJournal(mockCap, null),
      v = projectJournal(j).snapshot!;
    expect(v.cards[0]?.title).toBe('A-title');
    expect(v.cards.find((c) => c.id === id(21))?.columnId).toBe(mode === 'complete' ? id(11) : id(10));
    expect(r.incomplete).toBe(mode !== 'complete');
    expect(r.targets).toHaveLength(mode === 'complete' ? 2 : 1);
    const combined = clone(seed);
    combined.cards[0] = goalA.cards[0]!;
    if (mode === 'complete') combined.cards[1] = goalB.cards[1]!;
    expect(recoveryDigest(v)).toBe(recoveryDigest(combined));
  } finally {
    mockCap = cap0;
  }
});

import { mergeStructure, readStructure, filterRemoved } from './structure';

test('occupied removals wait for replay, absence alone never removes, stale revisions fail', async () => {
  await AsyncStorage.clear();
  const journal = await loadJournal(mockCap, seed);
  const goal = { ...seed, columns: seed.columns.slice(1, 2), board: { ...seed.board, name: 'next' } };
  const delta = { version: 1, revision: 8, removed: [id(10)] };
  const clock = readStructure(delta, goal, author, replicaId)!;
  const next = mergeStructure(journal, seed, goal, clock);
  expect(next.seed?.board.name).toBe('next');
  expect(filterRemoved({ snapshot: next.seed }, clock).snapshot?.columns).toHaveLength(3);
  expect(
    filterRemoved({ snapshot: { ...next.seed!, cards: [] } }, clock).snapshot.columns.map((c) => c.id),
  ).toEqual([id(11), id(12)]);
  expect(
    mergeStructure(next, next.seed!, seed, { ...clock, author: 'another', revision: 10 }).seed?.board.name,
  ).toBe('next');
  expect(() => mergeStructure(next, next.seed!, seed, { ...clock, revision: 7 })).toThrow();
  expect(() => readStructure({ ...delta, removed: [id(11)] }, goal, author, replicaId)).toThrow();
  expect(() => readStructure({ ...delta, revision: 0 }, goal, author, replicaId)).toThrow();
});
