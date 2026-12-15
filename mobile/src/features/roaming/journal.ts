import AsyncStorage from '@react-native-async-storage/async-storage';
import { sessionStorageKey } from '../../shared/storage/storage';
import type { LocalBoardSnapshot } from '../localFirst/model';
import { applyRoamingEvents, EMPTY_ROAMING_APPLY_STATE } from './merge';
import type { RoamingBoardEvent, RoamingCapability } from './types';

// One durable record: an inbox cannot advance beyond its materialized state.
// Keep events (including our own) to replay late prerequisites in clock order.
export interface ReplicaJournal {
  epoch: number;
  seed: LocalBoardSnapshot | null;
  events: RoamingBoardEvent[];
  pending: string[];
  clock: number;
  recovery?: Record<string, {head: string; seq: number; digest: string}>;
  wire?: Record<string, import("nostr-tools/pure").Event>;
  /** Nostr ids already verified, decrypted and merged: never verified again. */
  wireIds?: string[];
  /** Nostr ids that can never become valid under this epoch (bad ciphertext, other board). */
  rejectedWireIds?: string[];
}

/** Every relay id whose content this journal has already accounted for. */
export function knownWireIds(journal: ReplicaJournal) {
  return new Set([
    ...(journal.wireIds || []),
    ...(journal.rejectedWireIds || []),
    ...Object.values(journal.wire || {}).map(event => event.id),
  ]);
}

let writes = Promise.resolve<unknown>(undefined);
export function serializeReplica<T>(task: () => Promise<T>): Promise<T> {
  const run = writes.then(task, task);
  writes = run.then(() => undefined, () => undefined);
  return run;
}

function key(boardId: string) { return sessionStorageKey(`roaming/journal-v2/${boardId}`); }

export async function loadJournal(cap: RoamingCapability, seed: LocalBoardSnapshot | null) {
  const raw = await AsyncStorage.getItem(key(cap.boardId));
  if (raw) {
    const value = JSON.parse(raw) as ReplicaJournal;
    // Never let an in-flight read replace a newer epoch or silently
    // discard a still-unpublished intent at a generation change.
    if (value.epoch > cap.capabilityEpoch || (value.epoch !== cap.capabilityEpoch && value.pending.length))
      throw new Error('Смена доступа. Сохранены локальные изменения, требуется сверка журнала.');
    if (value.epoch === cap.capabilityEpoch) return {...value,seed:value.seed || seed};
  }
  return { epoch: cap.capabilityEpoch, seed, events: [], pending: [], clock: 0 } satisfies ReplicaJournal;
}

export function mergeJournal(journal: ReplicaJournal, incoming: RoamingBoardEvent[]) {
  const events = new Map(journal.events.map(event => [event.eventId, event]));
  for (const event of incoming) if (!events.has(event.eventId)) events.set(event.eventId, event);
  return {
    ...journal,
    events: [...events.values()],
    clock: incoming.reduce((clock, event) => {
      const versions = event.payload.fieldVersions;
      const stamps = versions && typeof versions === 'object' ? Object.values(versions) : [];
      return stamps.reduce<number>((value, stamp) => {
        const candidate = (stamp as {logicalClock?:number})?.logicalClock;
        return Number.isSafeInteger(candidate) ? Math.max(value, candidate!) : value;
      }, Math.max(clock, event.logicalClock));
    }, journal.clock),
  };
}

export function projectJournal(journal: ReplicaJournal) {
  return applyRoamingEvents(journal.seed, EMPTY_ROAMING_APPLY_STATE, journal.events);
}

export async function saveJournal(boardId: string, journal: ReplicaJournal) {
  await AsyncStorage.setItem(key(boardId), JSON.stringify(journal));
}

// Small separate record: a pull with nothing new must not rewrite the whole journal.
function cursorKey(boardId: string) { return sessionStorageKey(`roaming/pull-cursor/${boardId}`); }

export async function loadPullCursor(boardId: string) {
  try {
    const value = JSON.parse(await AsyncStorage.getItem(cursorKey(boardId)) || 'null') as {lastPullAt?: number} | null;
    return Number.isSafeInteger(value?.lastPullAt) ? value!.lastPullAt! : 0;
  } catch { return 0; }
}

export async function savePullCursor(boardId: string, lastPullAt: number) {
  await AsyncStorage.setItem(cursorKey(boardId), JSON.stringify({lastPullAt}));
}

// Transport traversal hint, NOT a coverage cursor. A new scan always samples the
// newest page; this hint lets a bounded deep scan resume after an app restart.
function scanKey(boardId:string) { return sessionStorageKey(`roaming/scan-hint-v1/${boardId}`); }
export async function loadScanHints(boardId:string,epoch:number):Promise<Record<string,number>> {
  try {
    const value = JSON.parse(await AsyncStorage.getItem(scanKey(boardId)) || 'null') as
      {epoch?:number;positions?:Record<string,number>} | null;
    if (value?.epoch !== epoch || !value.positions || typeof value.positions !== 'object') return {};
    const positions:Record<string,number>={};
    for (const [relay,until] of Object.entries(value.positions))
      if (Number.isSafeInteger(until) && until >= 0) positions[relay]=until;
    return positions;
  } catch { return {}; }
}
export async function saveScanHints(boardId:string,epoch:number,
  before:Readonly<Record<string,number>>,after:Readonly<Record<string,number>>) {
  if (JSON.stringify(before) === JSON.stringify(after)) return false;
  await AsyncStorage.setItem(scanKey(boardId),JSON.stringify({epoch,positions:after}));
  return true;
}
