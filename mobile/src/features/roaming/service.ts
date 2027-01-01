import { startPullTrace, type PullTrace, type PullTrigger } from '../../shared/debug/pullTrace';
import {operationActivity} from './activity';
import {verifyReplicationChain} from '../deviceLink/protocol';
import * as Crypto from 'expo-crypto';
import { getPublicKey, generateSecretKey } from 'nostr-tools/pure';
import { ringWriters } from '../ring/writers';

import type { Card } from '../../shared/types/api';
import {
  isChecklistOperation,
  operationCardId,
  type LocalBoardSnapshot,
  type LocalOperation,
} from '../localFirst/model';
import {
  decodeBoardKey,
  deriveBoardTag,
  openRoamingEvent,
  sealRoamingEvent,
} from './codec';
import { mapInSlices, throwIfCanceled, isSyncCanceled } from '../../shared/lib/uiBudget';
import { sessionStorageKey } from '../../shared/storage/storage';
import {
  knownWireIds,
  loadJournal,
  loadScanHints,
  mergeJournal,
  projectJournal,
  projectionKey,
  saveJournal,
  saveScanHints,
  serializeReplica,
} from './journal';
import { EMPTY_ROAMING_APPLY_STATE } from './merge';
import {
  createSignedNostrEvent,
  fetchFromRelays,
  publishToRelays,
} from './nostrRelay';
import {
  getOrCreateRoamingDeviceSecret,
  loadRoamingCapability,
  saveRoamingCapability,
} from './storage';
import {
  ROAMING_CAPABILITY_VERSION,
  ROAMING_PROTOCOL_VERSION,
  type RoamingBoardEvent,
  type RoamingCapability,
  type RoamingPublishResult,
  type RoamingPullResult,
} from './types';

function validateCapability(capability: RoamingCapability) {
  if (
    capability.formatVersion !== ROAMING_CAPABILITY_VERSION
    || capability.protocolVersion !== ROAMING_PROTOCOL_VERSION
  ) {
    throw new Error('Узел вернул несовместимый формат независимой доски.');
  }
  const key = decodeBoardKey(capability.boardKey);
  if (deriveBoardTag(key, capability.boardId) !== capability.boardTag) {
    throw new Error('Ключ доски не соответствует её анонимному тегу.');
  }
  if (capability.relays.length < 2) {
    throw new Error('Для независимой доски нужны хотя бы два реле.');
  }
  if (!Number.isInteger(capability.capabilityEpoch) || capability.capabilityEpoch < 1) {
    throw new Error('Узел вернул некорректное поколение доступа к доске.');
  }
  if (!Number.isInteger(capability.minimumRelayAcks) || capability.minimumRelayAcks < 1
    || capability.minimumRelayAcks > capability.relays.length) throw new Error('Некорректное число подтверждений relay.');
  return key;
}

async function identity() {
  const secretKey = await getOrCreateRoamingDeviceSecret(() => generateSecretKey());
  const publicKey = getPublicKey(secretKey);
  const replicaId = [
    publicKey.slice(0, 8),
    publicKey.slice(8, 12),
    `4${publicKey.slice(13, 16)}`,
    `a${publicKey.slice(17, 20)}`,
    publicKey.slice(20, 32),
  ].join('-');
  return { secretKey, publicKey, replicaId };
}

export async function getRoamingAuthorPublicKey() {
  return (await identity()).publicKey;
}

function fieldsFor(operation: LocalOperation) {
  if (operation.kind === 'board.appearance.update') return ['appearance'];
  if (operation.kind === 'card.delete') return ['__lifecycle'];
  if (isChecklistOperation(operation)) return ['checklists'];
  if (operation.kind === 'card.create') return ['*'];
  if (operation.kind === 'card.update') return Object.keys(operation.payload.input);
  if (operation.kind === 'card.move') return ['columnId', 'position', 'updatedAt'];
  return ['isArchived', 'archivedAt', 'updatedAt'];
}

function checklistDeltaFor(
  operation: LocalOperation,
  checklists: NonNullable<LocalBoardSnapshot['checklistsByCardId'][string]>,
) {
  if (!isChecklistOperation(operation)) return null;
  const cardId = operationCardId(operation);
  if (operation.kind === 'checklist.delete') {
    return {
      kind: 'checklist.delete',
      cardId,
      checklistId: operation.entityId,
      fieldMask: ['__lifecycle'],
      deletedAt: operation.createdAt,
    };
  }
  if (operation.kind === 'checklist.item.delete') {
    return {
      kind: 'checklist_item.delete',
      cardId,
      checklistId: operation.payload.checklistId,
      itemId: operation.entityId,
      fieldMask: ['__lifecycle'],
      deletedAt: operation.createdAt,
    };
  }

  const checklistId = operation.kind === 'checklist.item.create'
    || operation.kind === 'checklist.item.update'
    ? operation.payload.checklistId
    : operation.entityId;
  const checklist = checklists.find((candidate) => candidate.id === checklistId);
  if (!checklist) throw new Error('Чек-лист для relay-события не найден.');

  if (operation.kind === 'checklist.create' || operation.kind === 'checklist.update') {
    return {
      kind: 'checklist.put',
      cardId,
      checklistId,
      fieldMask: operation.kind === 'checklist.create'
        ? ['*']
        : Object.keys(operation.payload.input),
      checklist: { ...checklist, items: [] },
    };
  }

  const item = checklist.items.find((candidate) => candidate.id === operation.entityId);
  if (!item) throw new Error('Пункт чек-листа для relay-события не найден.');
  return {
    kind: 'checklist_item.put',
    cardId,
    checklistId,
    itemId: item.id,
    fieldMask: operation.kind === 'checklist.item.create'
      ? ['*']
      : Object.keys(operation.payload.input),
    item,
  };
}

function eventForCard(input: {
  capability: RoamingCapability;
  operation: LocalOperation;
  card: Card;
  checklists: LocalBoardSnapshot['checklistsByCardId'][string];
  replicaId: string;
  replicaSeq: number;
  logicalClock: number;
}): RoamingBoardEvent {
  if (input.operation.kind === 'card.delete') {
    return {
      protocolVersion: ROAMING_PROTOCOL_VERSION,
      eventId: input.operation.id,
      workspaceId: input.capability.workspaceId,
      boardId: input.capability.boardId,
      capabilityEpoch: input.capability.capabilityEpoch,
      replicaId: input.replicaId,
      replicaSeq: input.replicaSeq,
      logicalClock: input.logicalClock,
      entityType: 'card',
      entityId: input.operation.entityId,
      operation: 'card.delete',
      fieldMask: fieldsFor(input.operation),
      payload: { deletedAt: input.operation.createdAt },
      occurredAt: input.operation.createdAt,
    };
  }
  const checklistDelta = checklistDeltaFor(input.operation, input.checklists || []);
  return {
    protocolVersion: ROAMING_PROTOCOL_VERSION,
    eventId: input.operation.id,
    workspaceId: input.capability.workspaceId,
    boardId: input.capability.boardId,
    capabilityEpoch: input.capability.capabilityEpoch,
    replicaId: input.replicaId,
    replicaSeq: input.replicaSeq,
    logicalClock: input.logicalClock,
    entityType: 'card',
    entityId: input.card.id,
    operation: 'card.put',
    fieldMask: fieldsFor(input.operation),
    payload: {
      card: input.card,
      ...(checklistDelta ? { checklistDelta } : {}),
    },
    occurredAt: input.operation.createdAt,
  };
}

import { apiRequest as directRequest, getApiNodeOrigin as directOrigin } from '../../shared/api/client';
import { isPrivateNodeOrigin as privateOrigin, onLocalNetwork } from '../../shared/api/nodeReach';
const directSent=new Set<string>();
export async function publishEvent(
  capability: RoamingCapability,
  event: RoamingBoardEvent,
): Promise<RoamingPublishResult> {
  const boardKey = validateCapability(capability);
  const { secretKey } = await identity();
  if(capability.delegationChain?.length)event={...event,payload:{...event.payload,_deviceDelegation:capability.delegationChain}};
  let previous:string[]=[];
  const nostr = await serializeReplica(async () => {
    const journal = await loadJournal(capability, null);
    previous=journal.receipts?.[event.eventId]??[];
    if (journal.wire?.[event.eventId]) return journal.wire[event.eventId]!;
    const wire = createSignedNostrEvent({secretKey, kind: capability.eventKind,
      boardTag: capability.boardTag,
      content: sealRoamingEvent(event, boardKey, capability.boardTag, Crypto.getRandomBytes(24))});
    if (journal.events.some(item => item.eventId === event.eventId)) {
      journal.wire = {...journal.wire, [event.eventId]: wire};
      await saveJournal(capability.boardId, journal);
    }
    return wire;
  });
  if(onLocalNetwork()&&privateOrigin(directOrigin())&&!directSent.has(nostr.id)){
    void directRequest<boolean>('/sync/direct/'+capability.boardId,{method:'POST',body:JSON.stringify(nostr)},{timeoutMs:3500})
      .then(ok=>{if(ok){if(directSent.size>=512)directSent.clear();directSent.add(nostr.id)}}).catch(()=>{});
  }
  const result = await publishToRelays(
    capability.relays,
    nostr,
    capability.minimumRelayAcks,previous,async accepted=>serializeReplica(async()=>{
      const journal=await loadJournal(capability,null);
      if(journal.wire?.[event.eventId]?.id!==nostr.id)return;
      journal.receipts={...journal.receipts,[event.eventId]:accepted};
      await saveJournal(capability.boardId,journal);
    }),
  );
  return { eventId: event.eventId, ...result };
}

export async function installRoamingCapability(capability: RoamingCapability) {
  validateCapability(capability);
  await saveRoamingCapability(capability);
  return capability;
}

export async function publishBoardSnapshot(
  capability: RoamingCapability,
  snapshot: LocalBoardSnapshot,
) {
  if (!capability.canWrite) {
    throw new Error('Гостевой доступ не разрешает публиковать снимок доски.');
  }
  const { replicaId } = await identity();
  const timestamp = Date.now();
  const event: RoamingBoardEvent = {
    protocolVersion: ROAMING_PROTOCOL_VERSION,
    eventId: Crypto.randomUUID(),
    workspaceId: capability.workspaceId,
    boardId: capability.boardId,
    capabilityEpoch: capability.capabilityEpoch,
    replicaId,
    replicaSeq: timestamp,
    logicalClock: timestamp,
    entityType: 'board',
    entityId: capability.boardId,
    operation: 'board.snapshot',
    fieldMask: ['*'],
    payload: { snapshot },
    occurredAt: new Date(timestamp).toISOString(),
  };
  await serializeReplica(async () => {
    let journal = await loadJournal(capability, snapshot);
    event.payload.fieldVersions = projectJournal(journal).state.fieldVersions;
    journal = mergeJournal(journal, [event]);
    journal.pending.push(event.eventId);
    await saveJournal(capability.boardId, journal);
  });
  const result = await publishEvent(capability, event);
  await serializeReplica(async () => {
    const journal = await loadJournal(capability, snapshot);
    journal.pending = journal.pending.filter(id => id !== event.eventId);
    await saveJournal(capability.boardId, journal);
  });
  return result;
}

async function buildLocalOperation(
  capability: RoamingCapability,
  operation: LocalOperation,
  snapshot: LocalBoardSnapshot,
  logicalClock: number,
): Promise<RoamingBoardEvent> {
  if (!capability.canWrite) {
    throw new Error('Гостевой доступ не разрешает изменять доску.');
  }
  if (operation.kind === 'board.appearance.update') {
    const { replicaId } = await identity();
    return {
      protocolVersion: ROAMING_PROTOCOL_VERSION,
      eventId: operation.id,
      workspaceId: capability.workspaceId,
      boardId: capability.boardId,
      capabilityEpoch: capability.capabilityEpoch,
      replicaId,
      replicaSeq: logicalClock,
      logicalClock,
      entityType: 'board',
      entityId: capability.boardId,
      operation: 'board.appearance.put',
      fieldMask: fieldsFor(operation),
      payload: { appearance: operation.payload.optimistic },
      occurredAt: operation.createdAt,
    };
  }
  const cardId = operationCardId(operation);
  const card = operation.kind === 'card.delete'
    ? operation.payload.card
    : snapshot.cards.find((candidate) => candidate.id === cardId);
  if (!card) throw new Error('Локальная карточка для события не найдена.');
  const { replicaId } = await identity();
  return eventForCard({
    capability,
    operation,
    card,
    checklists: snapshot.checklistsByCardId[card.id] || [],
    replicaId,
    replicaSeq: logicalClock,
    logicalClock,
  });
}

/** Commit locally before attempting transport. Same event and clock on every retry. */
export async function commitLocalOperation(
  capability: RoamingCapability,
  operation: LocalOperation,
  snapshot: LocalBoardSnapshot,
  previousSnapshot: LocalBoardSnapshot = snapshot,
  recoverLegacy = false,
) {
  return serializeReplica(async () => {
    let journal = await loadJournal(capability, previousSnapshot);
    const existing = journal.events.find(event => event.eventId === operation.id || event.payload._replacesLocalOperation === operation.id);
    if (existing) return existing;
    const logicalClock = Math.max(Date.now() * 1000, journal.clock + 1);
    const event = await buildLocalOperation(capability, recoverLegacy ? {...operation,id:Crypto.randomUUID()} : operation, snapshot, logicalClock);
    event.payload.activity = operationActivity(operation,event);
    if (recoverLegacy) event.payload._replacesLocalOperation = operation.id;
    journal = mergeJournal(journal, [event]);
    journal.pending.push(event.eventId);
    await saveJournal(capability.boardId, journal);
    return event;
  });
}

export async function publishLocalOperation(
  capability: RoamingCapability, operation: LocalOperation, snapshot: LocalBoardSnapshot,
) {
  const event = await commitLocalOperation(capability, operation, snapshot);
  const result = await publishEvent(capability, event);
  await serializeReplica(async () => {
    const journal = await loadJournal(capability, snapshot);
    journal.pending = journal.pending.filter(id => id !== event.eventId);
    await saveJournal(capability.boardId, journal);
  });
  return result;
}

export async function recoverLocalReplica(capability: RoamingCapability, snapshot: LocalBoardSnapshot | null) {
  return serializeReplica(async () => projectJournal(await loadJournal(capability, snapshot)).snapshot);
}

export async function publishedOperationIds(capability: RoamingCapability) {
  return serializeReplica(async () => {
    const journal = await loadJournal(capability, null);
    const pending = new Set(journal.pending);
    return new Set(journal.events.filter(event => !pending.has(event.eventId)).flatMap(event =>
      [event.eventId, ...(typeof event.payload._replacesLocalOperation === 'string' ? [event.payload._replacesLocalOperation] : [])]));
  });
}

// Journal delivery survives a crash between journal commit and UI queue update.
export async function flushReplicaJournal(capability: RoamingCapability, signal?: AbortSignal) {
  const pending = await serializeReplica(async () => {
    const journal = await loadJournal(capability, null);
    const ids = new Set(journal.pending);
    return journal.events.filter(event => ids.has(event.eventId));
  });
  let failure: unknown;
  for (const event of pending) {
    throwIfCanceled(signal);
    try {
      await publishEvent(capability, event);
    } catch (error) {
      // Keep the original signed event pending. A rejected/oversize event
      // must not permanently block later publications in this pass.
      failure ??= error;
      continue;
    }
    await serializeReplica(async () => {
      const journal = await loadJournal(capability, null);
      journal.pending = journal.pending.filter(id => id !== event.eventId);
      delete journal.receipts?.[event.eventId];
      await saveJournal(capability.boardId, journal);
    });
  }
  if (failure) throw failure;
}

export interface PullOptions {
  signal?: AbortSignal | null;
  /**
   * full: bounded historical scan; coverage is not guaranteed.
   * incremental: check only newest relay page (no since cursor); periodic full scans history.
   */
  mode?: 'full' | 'incremental';
  /** if-changed: skip journal replay and the snapshot when nothing new arrived. */
  // The board screen reads the latest journal under its local edit lock.
  materialize?: 'always' | 'if-changed' | 'defer';
  attempt?: PullTrace;
  trigger?: PullTrigger;
}

async function pullRoamingBoardInternal(
  capability: RoamingCapability,
  currentSnapshot: LocalBoardSnapshot | null,
  options: PullOptions = {},
): Promise<RoamingPullResult> {
  const attempt = options.attempt || startPullTrace(options.trigger ?? 'other', options.mode ?? 'full');
  let failure: unknown = null;
  try {
    attempt?.mark('capability','begin');
    const boardKey = validateCapability(capability);
    attempt?.mark('capability','end',{epoch:capability.capabilityEpoch},'ok');
    const { signal } = options;
    attempt?.mark('journal_read','begin',{epoch:capability.capabilityEpoch});
    const {knownIds,scanHints} = await serializeReplica(async () => ({
      knownIds:knownWireIds(await loadJournal(capability,currentSnapshot)),
      scanHints:await loadScanHints(capability.boardId,capability.capabilityEpoch),
    }));
    // No NIP-01 EOSE/limit response proves coverage. Legacy cursor records are
    // deliberately not used to exclude old (possibly late-published) events.
    const pulledAt = Math.floor(Date.now() / 1000);
    attempt?.mark('journal_read','end',{known:knownIds.size,since:0,coverage_unproven:1},'ok');
    const response = await fetchFromRelays({
      relays: capability.relays,
      kind: capability.eventKind,
      boardTag: capability.boardTag,
      knownIds, scanHints, depth: options.mode === 'incremental' ? 'head' : 'deep',
      // Never use an unproven temporal cursor: incremental samples the head only.
      since: undefined,
      signal, attempt,
    });
    attempt?.mark('decode_authority','begin',{verified:response.events.length});
    let decryptFailed = 0;
    let scopeFailed = 0;
    const rejectedIds: string[] = [];
    const ringMembers = await ringWriters();
    const decoded = await mapInSlices(response.events, (nostr) => {
      let event: RoamingBoardEvent;
      try {
        event = openRoamingEvent(nostr.content, boardKey, capability.boardTag);
      } catch { decryptFailed += 1; rejectedIds.push(nostr.id); return null; }
      if (!Number.isSafeInteger(event.logicalClock) || event.logicalClock < 0
        || event.workspaceId !== capability.workspaceId || event.boardId !== capability.boardId
        || event.capabilityEpoch !== capability.capabilityEpoch) {
        scopeFailed += 1;
        rejectedIds.push(nostr.id);
        return null;
      }
      // Authority is not cached as rejected: the trusted writer set may grow.
      try {
        const knownWriter = capability.writerPublicKeys.includes(nostr.pubkey.toLowerCase())
          || ringMembers.has(nostr.pubkey.toLowerCase());
        const proof = event.payload._deviceDelegation;
        if (!knownWriter && proof) {
          // Validate authority at signing time: a peer may receive stored work later.
          const {root, grant} = verifyReplicationChain(proof as import('nostr-tools/pure').Event[], nostr.pubkey, nostr.created_at);
          if (!capability.delegationRoots?.includes(root) || grant.boardId !== capability.boardId
            || grant.workspaceId !== capability.workspaceId || grant.epoch !== capability.capabilityEpoch) return null;
        } else if (!knownWriter && (capability.writerPublicKeys.length || capability.capabilityEpoch > 1)) return null;
      } catch { return null; }
      return { event, wireId: nostr.id };
    }, { signal });
    const accepted = decoded.filter((item): item is {event: RoamingBoardEvent; wireId: string} => Boolean(item));
    const events = accepted.map(item => item.event);
    attempt?.mark('admission','point',{accepted:accepted.length},'ok');
    attempt?.mark('decode_authority','end',{verified:response.events.length,decrypt_failed:decryptFailed,scope_failed:scopeFailed,
      authority_failed:response.events.length-decryptFailed-scopeFailed-accepted.length,accepted:accepted.length},'ok');
    throwIfCanceled(signal);
    attempt?.mark('journal_wait','begin');
    const result = await serializeReplica(async () => {
      attempt?.mark('journal_wait','end',{},'ok');
      attempt?.mark('journal_merge','begin');
      let journal = await loadJournal(capability, currentSnapshot);
      const before = new Set(journal.events.map(event => event.eventId));
      const fresh = events.filter(event => !before.has(event.eventId));
      const recordIds = accepted.length > 0 || rejectedIds.length > 0;
      if (fresh.length || recordIds) {
        journal = mergeJournal(journal, events);
        journal.wireIds = [...new Set([...(journal.wireIds || []), ...accepted.map(item => item.wireId)])];
        journal.rejectedWireIds = [...new Set([...(journal.rejectedWireIds || []), ...rejectedIds])];
        attempt?.mark('journal_merge','end',{fresh:fresh.length,journal_added:journal.events.length-before.size,journal_events:journal.events.length,pending:journal.pending.length},'ok');
        attempt?.mark('journal_persist','begin');
        await saveJournal(capability.boardId, journal);
        attempt?.mark('journal_persist','end',{},'ok');
      } else {
        attempt?.mark('journal_merge','end',{fresh:0,journal_added:0,journal_events:journal.events.length,pending:journal.pending.length},'ok');
        attempt?.mark('journal_persist','point',{},'skipped');
      }
      attempt?.mark('scan_hint_persist','begin');
      const hintChanged = await saveScanHints(capability.boardId,capability.capabilityEpoch,scanHints,response.scanHints ?? scanHints);
      attempt?.mark('scan_hint_persist','end',{changed:Number(hintChanged)},'ok');
      if (options.materialize === 'defer' || (!fresh.length && options.materialize === 'if-changed')) {
        attempt?.mark('dependency','point',{unchanged:Number(!fresh.length)},'skipped');
        attempt?.mark('replay','point',{},'skipped');
        return {
          snapshot: null,
          applyState: { ...EMPTY_ROAMING_APPLY_STATE, lastRelayPullAt: pulledAt },
          received: events.length, applied: 0, relayCount: response.relayCount, partialCount: response.partialCount, changed: fresh.length > 0,
          projectionKey: projectionKey(journal),
        };
      }
      attempt?.mark('replay','begin',{journal_events:journal.events.length});
      const merged = projectJournal(journal);
      attempt?.mark('replay','end',{applied:merged.applied,snapshot:Number(Boolean(merged.snapshot)),cards:merged.snapshot?.cards.length ?? 0,tombstones:Object.keys(merged.state.tombstones || {}).length},'ok');
      // pending is the outgoing queue, not unresolved incoming dependencies.
      attempt?.mark('dependency','point',{},'skipped');
      return {
        snapshot: merged.snapshot,
        applyState: { ...merged.state, lastRelayPullAt: pulledAt },
        received: events.length, applied: merged.applied, relayCount: response.relayCount, partialCount: response.partialCount,
        changed: fresh.length > 0,
        projectionKey: projectionKey(journal),
      };
    });
    attempt?.mark('cursor_persist','point',{coverage_unproven:1},'skipped');
    attempt?.mark('pull_result','point',{accepted:result.received,applied:result.applied,eose:result.relayCount,changed:Number(Boolean(result.changed)),snapshot:Number(Boolean(result.snapshot)),pages:response.pages ?? 1,partial:response.partialCount ?? 0,coverage_unproven:1},'partial');
    return result;
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    if (!options.attempt) attempt?.finish(failure);
  }
}

export { loadRoamingCapability };

/** Board and Activity share delivery on the same board/epoch. A full pull never
 * joins a weaker incremental flight; it is queued after that flight instead.
 * A joined caller reprojects its own seed when it requires a materialized value.
 */
const boardPulls = new Map<string,{mode:'full'|'incremental';promise:Promise<RoamingPullResult>}>();
export async function pullRoamingBoard(capability:RoamingCapability,
  currentSnapshot:LocalBoardSnapshot|null, options:PullOptions = {}):Promise<RoamingPullResult> {
  // Coalesce only identical capability/authority contexts. The key stays in
  // process memory and must never be logged (capability contains boardKey).
  const key = JSON.stringify([sessionStorageKey('roaming/pull'), capability]);
  const mode = options.mode ?? 'full';
  const running = boardPulls.get(key);
  if (running) {
    if (mode === 'full' && running.mode !== 'full') {
      // Promotion: a weak in-flight request may not satisfy a manual/full one.
      try { await running.promise; } catch { /* the stronger retry is still needed */ }
      throwIfCanceled(options.signal);
      return pullRoamingBoard(capability,currentSnapshot,options);
    }
    const attempt = options.attempt || startPullTrace(options.trigger ?? 'other',mode);
    attempt?.mark('coalesce','point',{coalesced:1},'ok');
    let joinedFailure:unknown = null;
    try {
      throwIfCanceled(options.signal);
      validateCapability(capability);
      let result:RoamingPullResult;
      try { result = await running.promise; }
      catch (error) {
        throwIfCanceled(options.signal);
        // A canceled leader must not cancel an independent Activity/Board consumer.
        if (isSyncCanceled(error))
          return await pullRoamingBoard(capability,currentSnapshot,options);
        throw error;
      }
      throwIfCanceled(options.signal);
      if (options.materialize === 'defer' || (options.materialize === 'if-changed' && !result.changed)) return {...result,snapshot:null};
      const merged = await serializeReplica(async () => projectJournal(await loadJournal(capability,currentSnapshot)));
      return {...result,snapshot:merged.snapshot,applyState:{...merged.state,lastRelayPullAt:result.applyState.lastRelayPullAt},applied:merged.applied};
    } catch (error) {joinedFailure=error;throw error;}
    finally { if (!options.attempt) attempt?.finish(joinedFailure); }
  }
  const promise = pullRoamingBoardInternal(capability,currentSnapshot,options);
  boardPulls.set(key,{mode,promise});
  void promise.then(() => { if (boardPulls.get(key)?.promise === promise) boardPulls.delete(key); },
    () => { if (boardPulls.get(key)?.promise === promise) boardPulls.delete(key); });
  return promise;
}
