import {filterRemoved,type StructureClock} from './structure';
import AsyncStorage from '@react-native-async-storage/async-storage';
import { sessionStorageKey } from '../../shared/storage/storage';
import type { LocalBoardSnapshot } from '../localFirst/model';
import { throwIfCanceled, UI_SLICE_MS, yieldToUi } from '../../shared/lib/uiBudget';
import { roamingSteps, applyRoamingEvents, EMPTY_ROAMING_APPLY_STATE } from './merge';
import type { RoamingBoardEvent, RoamingCapability } from './types';

// One durable record: an inbox cannot advance beyond its materialized state.
// Keep events (including our own) to replay late prerequisites in clock order.
export interface ReplicaJournal {
  epoch: number;
  seed: LocalBoardSnapshot | null;
  events: RoamingBoardEvent[];
  pending: string[];
  clock: number;
  structure?: StructureClock;
  recovery?: Record<string, {head: string; seq: number; digest: string;
    // Absent on Lab <=38. Counts describe the signed goal, never the UI cache.
    goal?: {ref_id:string; columns:number; cards:number; facts:number};
  }>;
  receipts?: Record<string,string[]>;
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
  return filterRemoved(applyRoamingEvents(journal.seed, EMPTY_ROAMING_APPLY_STATE, journal.events),journal.structure);
}

export async function saveJournal(boardId: string, journal: ReplicaJournal) {
  await AsyncStorage.setItem(key(boardId), JSON.stringify(journal));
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

// Projection inputs are append-only for one epoch. ACKs, relay scan hints
// and duplicate wire copies do not change the board. A recovery head may
// add columns to the seed even without introducing any new events.
export function projectionKey(journal: ReplicaJournal) {
  return JSON.stringify([journal.epoch, journal.events.map(event => event.eventId),
    journal.structure, journal.recovery, journal.seed?.columns?.map(column => column.id)]);
}

export async function projectForScreen(journal:ReplicaJournal, signal?:AbortSignal) {
  throwIfCanceled(signal);
  const steps = roamingSteps(journal.seed, EMPTY_ROAMING_APPLY_STATE, journal.events);
  let start = Date.now();
  for (;;) {
    const step = steps.next();
    if (step.done) return filterRemoved(step.value,journal.structure);
    if (Date.now() - start >= UI_SLICE_MS) {
      await yieldToUi();
      throwIfCanceled(signal);
      start = Date.now();
    }
  }
}
