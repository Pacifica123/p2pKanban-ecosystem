import * as Crypto from 'expo-crypto';
import {useAuth} from '../auth/AuthProvider';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AppState } from 'react-native';

import { RecoveryNoReply } from '../roaming/nostrRelay';
import { recoverFromWriters, recoveryAlias, recoveryDigest, NoWriterHead } from '../roaming/recovery';
import { loadJournal, projectForScreen, projectionKey, serializeReplica } from '../roaming/journal';
import { useNetwork } from '../../app/NetworkProvider';
import { isPrivateNodeOrigin } from '../../shared/api/nodeReach';
import { prepareSnapshot } from './prepareSnapshot';
import { apiRequest, ApiError, getApiNodeOrigin, isNetworkError } from '../../shared/api/client';
import { startPullTrace, type PullTrace, type PullTrigger } from '../../shared/debug/pullTrace';
import { logLine, trace, isJournalDebugMode } from '../../shared/errorReport/journal';
import { SyncCanceledError, isSyncCanceled, throwIfCanceled, yieldToUi } from '../../shared/lib/uiBudget';
import {
  applyLocalCardVisibility,
  hideCardOnThisDevice,
  loadLocallyHiddenCards,
  pruneLocallyHiddenCards,
  reconcileHiddenCardsWithCoordinator,
  restoreCardOnThisDevice,
  type LocallyHiddenCard,
} from './localVisibility';
import {
  archiveCard as archiveCardRemote,
  createCard as createCardRemote,
  createChecklist as createChecklistRemote,
  createChecklistItem as createChecklistItemRemote,
  deleteCard as deleteCardRemote,
  deleteChecklist as deleteChecklistRemote,
  deleteChecklistItem as deleteChecklistItemRemote,
  moveCard as moveCardRemote,
  provisionRoamingBoard,
  unarchiveCard as unarchiveCardRemote,
  updateBoardAppearance as updateBoardAppearanceRemote,
  updateCard as updateCardRemote,
  updateChecklist as updateChecklistRemote,
  updateChecklistItem as updateChecklistItemRemote,
} from '../../shared/api/endpoints';
import type {
  Card,
  Checklist,
  ChecklistItem,
  UpdateBoardAppearanceRequest,
} from '../../shared/types/api';
import {
  getRoamingAuthorPublicKey,
  installRoamingCapability,
  loadRoamingCapability,
  publishBoardSnapshot,
  commitLocalOperation,
  flushReplicaJournal,
  publishedOperationIds,
  pullRoamingBoard,
} from '../roaming/service';
import { resetRoamingApplyState } from '../roaming/storage';
import type { RoamingCapability } from '../roaming/types';
import { touchWorkspaceSync } from '../sync/syncService';
import {
  applyOperation,
  applyOperations,
  createTemporaryCard,
  createTemporaryChecklist,
  createTemporaryChecklistItem,
  isChecklistOperation,
  isTemporaryCardId,
  isTemporaryChecklistId,
  isTemporaryChecklistItemId,
  mergeBoardSnapshots,
  operationAffectsCard,
  operationCardId,
  replaceChecklist,
  replaceChecklistItem,
  replaceCreatedCard,
  replaceCreatedChecklist,
  replaceCreatedChecklistItem,
  type LocalBoardSnapshot,
  type LocalOperation,
} from './model';
import {
  loadLocalBoardState,
  loadBoardSnapshot,
  loadOperationQueue,
  persistBoardAndQueue,
  persistServerSnapshot,
  serializeLocalState,
} from './repository';
import { fetchBoardSnapshot } from './snapshot';
import { moveCardReminder } from '../reminders/service';
import {
  hasPendingPublication,
} from './delivery';

export interface LocalBoardRuntime {
  snapshot: LocalBoardSnapshot | null;
  hydrated: boolean;
  opening: boolean;
  refreshing: boolean;
  flushing: boolean;
  pendingCount: number;
  relayPendingCount: number;
  failedCount: number;
  canEdit: boolean;
  syncMode: 'node' | 'roaming';
  relayCount: number;
  oldestWriterAt?: number;
  recoveryNote?: string;
  recoveryStatus?: 'checking'|'unavailable'|'different'|'matched';
  lastError: string | null;
  refresh: () => Promise<void>;
  retryFailed: () => Promise<void>;
  createCard: (input: {
    title: string;
    description?: string;
    columnId: string;
    priority?: Card['priority'];
  }) => Promise<Card>;
  updateAppearance: (input: UpdateBoardAppearanceRequest) => Promise<void>;
  updateCard: (cardId: string, input: Partial<Pick<
    Card,
    'title' | 'description' | 'priority' | 'startAt' | 'dueAt'
  >>) => Promise<void>;
  moveCard: (
    cardId: string,
    targetColumnId: string,
    position?: number | null,
  ) => Promise<void>;
  archiveCard: (cardId: string) => Promise<void>;
  unarchiveCard: (cardId: string) => Promise<void>;
  deleteCard: (cardId: string) => Promise<void>;
  locallyHiddenCards: Card[];
  hideCardLocally: (cardId: string) => Promise<void>;
  restoreCardLocally: (cardId: string) => Promise<void>;
  mergeCoordinatorCard: (card: Card) => Promise<void>;
  getCardChecklists: (cardId: string) => Checklist[];
  createChecklist: (cardId: string, title: string) => Promise<void>;
  updateChecklist: (cardId: string, checklistId: string, title: string) => Promise<void>;
  deleteChecklist: (cardId: string, checklistId: string) => Promise<void>;
  createChecklistItem: (
    cardId: string,
    checklistId: string,
    title: string,
  ) => Promise<void>;
  updateChecklistItem: (
    cardId: string,
    checklistId: string,
    itemId: string,
    input: { title?: string; position?: number | null; isDone?: boolean | null },
  ) => Promise<void>;
  deleteChecklistItem: (
    cardId: string,
    checklistId: string,
    itemId: string,
  ) => Promise<void>;
  toggleChecklistItem: (
    cardId: string,
    checklistId: string,
    itemId: string,
    isDone: boolean,
  ) => Promise<void>;
  cardOperationState: (cardId: string) => 'pending' | 'failed' | null;
}

function now() {
  return new Date().toISOString();
}

function operationBase(boardId: string, entityId: string, accessEpoch: number) {
  return {
    id: Crypto.randomUUID(),
    boardId,
    entityId,
    status: 'pending' as const,
    accessEpoch,
    createdAt: now(),
    attempts: 0,
    lastError: null,
  };
}

function message(error: unknown) {
  return error instanceof Error ? error.message : 'Не удалось синхронизировать изменения.';
}

function coordinatorUnavailable(error: unknown) {
  return isNetworkError(error)
    || (error instanceof ApiError && [408, 502, 503, 504].includes(error.status));
}

function canPublishThroughRoaming(operation: LocalOperation) {
  if (isTemporaryCardId(operationCardId(operation))) return false;
  if (isTemporaryChecklistId(operation.entityId)) return false;
  if (isTemporaryChecklistItemId(operation.entityId)) return false;
  if (
    isChecklistOperation(operation)
    && 'checklistId' in operation.payload
    && isTemporaryChecklistId(operation.payload.checklistId)
  ) return false;
  return true;
}

function replaceCardInSnapshot(snapshot: LocalBoardSnapshot, card: Card) {
  return {
    ...snapshot,
    cards: snapshot.cards.map((candidate) => candidate.id === card.id ? card : candidate),
    cachedAt: card.updatedAt,
  };
}

function removeCardFromSnapshot(snapshot: LocalBoardSnapshot, cardId: string) {
  const checklistsByCardId = { ...snapshot.checklistsByCardId };
  delete checklistsByCardId[cardId];
  return {
    ...snapshot,
    cards: snapshot.cards.filter((card) => card.id !== cardId),
    checklistsByCardId,
    cachedAt: now(),
  };
}

function nextCardPosition(snapshot: LocalBoardSnapshot, columnId: string, cardId: string) {
  return snapshot.cards
    .filter((card) => card.columnId === columnId && card.id !== cardId && !card.isArchived)
    .reduce((highest, card) => Math.max(highest, card.position), 0) + 1000;
}

/** A full relay pull also collects work that offline peers published late. */
const FULL_PULL_INTERVAL_MS = 10 * 60_000;
const SYNC_INTERVAL_MS = 15_000;
const MAX_RETRY_DELAY_MS = 5 * 60_000;

function pendingKey(operations: LocalOperation[]) {
  return operations.filter(hasPendingPublication).map((operation) => operation.id).join('|');
}

export interface LocalBoardOptions {
  /** False while the screen is covered or the app is in background: no periodic sync. */
  active?: boolean;
}

export function useLocalBoard(
  boardId: string,
  workspaceId: string,
  accessEpoch = 1,
  canEdit = true,
  options: LocalBoardOptions = {},
): LocalBoardRuntime {
  const screenActive = options.active ?? true;
  const { isOnline, networkType } = useNetwork();
  const {user} = useAuth();
  const [snapshot, setSnapshot] = useState<LocalBoardSnapshot | null>(null);
  const [operations, setOperations] = useState<LocalOperation[]>([]);
  const [preparing,setPreparing] = useState(false);
  const [opening,setOpening] = useState(true);
  const networkRef = useRef(networkType);
  networkRef.current = networkType;
  const [hydrated, setHydrated] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [flushing, setFlushing] = useState(false);
  const [readError, setReadError] = useState<string | null>(null);
  const [sendError, setSendError] = useState<string | null>(null);
  const lastError = [readError, sendError].filter(Boolean).join(' · ') || null;
  const [syncMode, setSyncMode] = useState<'node' | 'roaming'>('node');
  const [proof,setProof] = useState<{targets:string[];incomplete:boolean;oldest?:number}|null>(null);
  const [recoveryNote,setRecoveryNote] = useState('');
  const [observedAttempt,setObservedAttempt] = useState<number>();
  useEffect(()=>{
    if (observedAttempt == null || snapshot?.board.id !== boardId) return;
    trace('recovery-screen',()=>JSON.stringify({attempt:observedAttempt,board:recoveryAlias(boardId),
      columns:snapshot.columns.length,cards:snapshot.cards.length}));
  },[observedAttempt,boardId,snapshot]);
  const recoveryBusy = useRef<AbortSignal|null>(null);
  const recoveryStatus = useMemo(() => {
    if (!proof) return 'checking' as const;
    if (proof.incomplete || !proof.targets.length || !snapshot) return 'unavailable' as const;
    const digest = recoveryDigest(snapshot);
    return proof.targets.every(t => t === digest) ? 'matched' as const : 'different' as const;
  }, [proof,snapshot]);
  const [relayCount, setRelayCount] = useState(0);
  const [locallyHidden, setLocallyHidden] = useState<LocallyHiddenCard[]>([]);
  const snapshotRef = useRef<LocalBoardSnapshot | null>(null);
  const openTraceRef = useRef<PullTrace | undefined>(undefined);
  const renderTraceRef = useRef<{ snapshot: LocalBoardSnapshot | null; attempt: PullTrace } | null>(null);
  const operationsRef = useRef<LocalOperation[]>([]);
  const roamingCapabilityRef = useRef<RoamingCapability | null>(null);
  const flushLock = useRef(false);
  const refreshLock = useRef(false);
  const deferredFullRef = useRef<{trigger:PullTrigger; waiters:Array<() => void>} | null>(null);
  const nodeUnavailableUntilRef = useRef(0);
  const lastFullPullRef = useRef(0);
  const readRetry = useRef({failures:0, at:0});
  const sendRetry = useRef({failures:0, at:0});
  const projected = useRef<{key:string; snapshot:LocalBoardSnapshot} | null>(null);
  const journalPending = useRef(false);
  // One controller per opened board: leaving the screen stops its sync between steps.
  const lifecycleRef = useRef<AbortController>(new AbortController());
  const isOnlineRef = useRef(isOnline);
  isOnlineRef.current = isOnline;

  const currentAccessEpoch = useCallback(() => Math.max(
    accessEpoch,
    roamingCapabilityRef.current?.capabilityEpoch || 1,
  ), [accessEpoch]);

  const runSerialized = useCallback(serializeLocalState, []);

  const applyState = useCallback((
    nextSnapshot: LocalBoardSnapshot | null,
    nextOperations: LocalOperation[],
    attempt?: PullTrace,
  ) => {
    if (lifecycleRef.current.signal.aborted) return;
    const previous = renderTraceRef.current;
    if (previous) previous.attempt.mark('react_effect','point',{},'superseded');
    renderTraceRef.current = attempt ? {snapshot: nextSnapshot, attempt} : null;
    attempt?.mark('state_enqueue','point',{snapshot:Number(Boolean(nextSnapshot)),cards:nextSnapshot?.cards.length ?? 0},'ok');
    snapshotRef.current = nextSnapshot;
    operationsRef.current = nextOperations;
    setSnapshot(nextSnapshot);
    setOperations(nextOperations.filter((operation) => operation.boardId === boardId));
  }, [boardId]);

  useEffect(() => {
    const pending = renderTraceRef.current;
    if (pending && pending.snapshot === snapshot) {
      renderTraceRef.current = null;
      pending.attempt.mark('react_effect','point',{snapshot:Number(Boolean(snapshot)),cards:snapshot?.cards.length ?? 0},'ok');
      pending.attempt.mark('observed','point',{snapshot:Number(Boolean(snapshot))},'ok');
    }
  });

  // Pull, writer recovery and reopening share a single projection path.
  // Read again under the local lock, since a tap may have committed while
  // a network request was running. Never replay a queued create over a
  // newer Web change if that create is already present in the journal.
  const reconcile = useCallback(async (cap:RoamingCapability, signal:AbortSignal, attempt?:PullTrace) => {
    attempt?.mark('local_wait','begin');
    return runSerialized(async () => {
      attempt?.mark('local_wait','end',{},'ok');
      throwIfCanceled(signal);
      const journal = await serializeReplica(() => loadJournal(cap,snapshotRef.current));
      throwIfCanceled(signal);
      journalPending.current = journal.pending.length > 0;
      const key = projectionKey(journal);
      if (projected.current?.key === key && projected.current.snapshot === snapshotRef.current) {
        attempt?.mark('recover','point',{},'skipped');
        return 'unchanged';
      }
      const queue = await loadOperationQueue();
      attempt?.mark('recover','begin');
      const {snapshot: restored, state} = await projectForScreen(journal,signal);
      attempt?.mark('recover','end',{snapshot:Number(Boolean(restored)),cards:restored?.cards.length ?? 0},'ok');
      if (!restored) return 'empty';
      const represented = new Set(journal.events.flatMap(e => [e.eventId,e.payload._replacesLocalOperation]));
      const legacy = queue.filter(op => op.boardId === boardId && !represented.has(op.id)
        && op.accessEpoch === cap.capabilityEpoch && !state.tombstones[operationCardId(op)]);
      const hidden = await pruneLocallyHiddenCards(boardId,Object.keys(state.tombstones));
      throwIfCanceled(signal);
      const visible = applyLocalCardVisibility(applyOperations(restored,legacy),hidden);
      if (snapshotRef.current && JSON.stringify(visible) === JSON.stringify(snapshotRef.current)) {
        projected.current = {key,snapshot:snapshotRef.current};
        setLocallyHidden(hidden);
        attempt?.mark('snapshot_persist','point',{},'skipped');
        return 'equal';
      }
      attempt?.mark('snapshot_persist','begin',{cards:visible.cards.length});
      await persistBoardAndQueue(visible,queue);
      attempt?.mark('snapshot_persist','end',{},'ok');
      throwIfCanceled(signal);
      setLocallyHidden(hidden);
      applyState(visible,queue,attempt);
      projected.current = {key,snapshot:visible};
      return 'written';
    });
  }, [applyState,boardId,runSerialized]);

  // The board repair path does not queue behind a historical scan, flush
  // or Activity. Only the local projection is serialized with user edits.
  const checkWriters = useCallback(async () => {
    const signal = lifecycleRef.current.signal;
    if (!isOnlineRef.current || signal.aborted || recoveryBusy.current === signal) {
      trace('recovery',()=>signal.aborted?'skip:cancelled':!isOnlineRef.current?'skip:offline':'skip:busy');
      return;
    }
    recoveryBusy.current = signal;
    const began=Date.now();
    let attempt:number|undefined;
    let persist = 'not_started';
    let directNote='';
    const finish=(reason:string)=>{
      if (signal.aborted) return;
      const view=snapshotRef.current;
      setObservedAttempt(attempt);
      setRecoveryNote(new Date().toLocaleTimeString() + ' · ' + reason);
      logLine('info','recovery-ui',JSON.stringify({attempt,board:recoveryAlias(boardId),reason,persist,
        queue:operationsRef.current.filter(op=>op.boardId===boardId).length,
        ms:Date.now()-began,columns:view?.columns.length,cards:view?.cards.length}));
    };
    try {
      const cap = await loadRoamingCapability(boardId);
      if (!cap || cap.workspaceId !== workspaceId || signal.aborted) {
        trace('recovery',()=>signal.aborted?'skip:cancelled':!cap?'skip:no-capability':'skip:workspace');
        if (!signal.aborted) setRecoveryNote('нет доступа к сверке');
        return;
      }
      roamingCapabilityRef.current=cap;
      setRecoveryNote('идёт проверка');
      if (['wifi','ethernet'].includes(networkRef.current) && isPrivateNodeOrigin(getApiNodeOrigin())) {
        try {
          const frames=await apiRequest<import('nostr-tools/pure').Event[]|null>('/sync/direct/'+boardId,{signal},{timeoutMs:3500});
          if(frames && !signal.aborted){
            const local=await recoverFromWriters(cap,snapshotRef.current,signal,id=>{attempt=id},frames);
            persist=await reconcile(cap,signal);
            if(!signal.aborted){
              setProof(local);
              directNote='LAN · '+(local.targets.every(d=>snapshotRef.current&&d===recoveryDigest(snapshotRef.current))?'версия узла совпала':'есть различия');
              finish(directNote);
            }
          }
        } catch {trace('recovery',()=> 'LAN недоступен или версия не принята');}
      }
      if(signal.aborted)return;
      setObservedAttempt(undefined);
      const result = await recoverFromWriters(cap,snapshotRef.current,signal,id=>{attempt=id;});
      persist = 'reconcile_failed';
      persist = await reconcile(cap,signal);
      if (isJournalDebugMode() && !signal.aborted) {
        try {
          await runSerialized(async()=>{
            const disk=await loadBoardSnapshot(boardId);
            if (signal.aborted) return;
            const current=snapshotRef.current;
            trace('recovery-disk',()=>JSON.stringify({attempt,board:recoveryAlias(boardId),
              columns:disk?.columns.length,cards:disk?.cards.length,
              sameScope:disk && current ? recoveryDigest(disk)===recoveryDigest(current) : null}));
          });
        } catch { trace('recovery-disk',()=>JSON.stringify({attempt,board:recoveryAlias(boardId),error:'read_failed'})); }
      }
      const view=snapshotRef.current;
      const digest=view && recoveryDigest(view);
      finish((directNote?'LAN и реле · ':'')+(result.incomplete || !digest ? view ? 'доступна частичная копия' : 'неполные данные' :
        result.targets.every(t=>t===digest) ? 'совпало с полученными копиями · свежесть неизвестна' : 'есть различия'));
      if (!signal.aborted) setProof(previous =>
        previous && previous.oldest === result.oldest && previous.incomplete === result.incomplete &&
        previous.targets.length === result.targets.length &&
        previous.targets.every((value,index) => result.targets[index] === value)
          ? previous : result);
    } catch (error) {
      if(directNote){finish(directNote+' · сверка реле не завершена');return;}
      finish(error instanceof RecoveryNoReply ? 'нет ответа реле' :
        error instanceof NoWriterHead ? 'нет копии автора' : 'сверка не завершена');
      if (!signal.aborted) setProof(previous => previous?.incomplete && !previous.targets.length
        ? previous : {targets:[],incomplete:true});
    } finally {
      if (recoveryBusy.current === signal) recoveryBusy.current = null;
    }
  }, [boardId,reconcile,runSerialized,workspaceId]);

  // Cold LAN read runs beside the relay scan. Re-read under the same lock as
  // taps and projections, including when a list preparation won the race.
  const prepareEmpty = useCallback(async (cap:RoamingCapability, signal:AbortSignal) => {
    if (signal.aborted || snapshotRef.current || !isOnlineRef.current ||
        !['wifi','ethernet'].includes(networkRef.current) || !isPrivateNodeOrigin(getApiNodeOrigin()) ||
        cap.workspaceId !== workspaceId || cap.boardId !== boardId) return;
    setPreparing(true);
    try {
      if (!await loadBoardSnapshot(boardId) && !signal.aborted) await prepareSnapshot(cap,null);
      await runSerialized(async () => {
        if (signal.aborted || snapshotRef.current) return;
        const [saved, hidden, active] = await Promise.all([
          loadLocalBoardState(boardId), loadLocallyHiddenCards(boardId), loadRoamingCapability(boardId),
        ]);
        if (signal.aborted || !saved.snapshot || saved.snapshot.workspaceId !== workspaceId ||
            active?.capabilityEpoch !== cap.capabilityEpoch || active.boardKey !== cap.boardKey) return;
        setLocallyHidden(hidden);
        applyState(applyLocalCardVisibility(saved.snapshot,hidden),saved.operations);
        trace('board',()=> 'Подготовленная копия открыта без повторного входа');
      });
    } catch {
      if (!signal.aborted) trace('board',()=> 'Подготовка по LAN не завершена, продолжаем чтение реле');
    } finally {
      if (!signal.aborted) setPreparing(false);
    }
  }, [applyState,boardId,runSerialized,workspaceId]);

  const noteResult = useCallback((direction:'read'|'send', error:unknown, signal:AbortSignal) => {
    if (signal.aborted || isSyncCanceled(error)) return;
    const retry = direction === 'read' ? readRetry.current : sendRetry.current;
    if (error) {
      retry.failures++;
      logLine('warn', 'board', `доска ${boardId.slice(0, 8)} · ${direction} · попытка ${retry.failures}`, error);
      retry.at = Date.now() + Math.min(SYNC_INTERVAL_MS * 2 ** (retry.failures - 1), MAX_RETRY_DELAY_MS);
      (direction === 'read' ? setReadError : setSendError)(message(error));
    } else {
      retry.failures = retry.at = 0;
    }
  }, [boardId]);

  const refresh = useCallback(async (request: { full?: boolean; trigger?: PullTrigger } = {}) => {
    if (!isOnlineRef.current) return;
    if (refreshLock.current) {
      if (!request.full) return;
      return new Promise<void>(resolve => {
        if (!deferredFullRef.current) deferredFullRef.current = {trigger:request.trigger ?? 'manual',waiters:[]};
        if (request.trigger === 'manual') deferredFullRef.current.trigger = 'manual';
        deferredFullRef.current.waiters.push(resolve);
      });
    }
    const signal = lifecycleRef.current.signal;
    refreshLock.current = true;
    // A routine poll should not rerender every card twice when idle.
    if (request.trigger !== 'interval') setRefreshing(true);
    let failure: unknown = null;
    let attempt: PullTrace | undefined;
    try {
      const installed = await loadRoamingCapability(boardId) || roamingCapabilityRef.current;
      if (installed) {
        roamingCapabilityRef.current = installed;
        const mode = request.full || Date.now() - lastFullPullRef.current >= FULL_PULL_INTERVAL_MS
          ? 'full' as const
          : 'incremental' as const;
        attempt = startPullTrace(request.trigger ?? 'other', mode, openTraceRef.current);
        const relay = await pullRoamingBoard(installed, snapshotRef.current, {
          signal, mode, materialize: 'defer', attempt,
        });
        if (mode === 'full') lastFullPullRef.current = Date.now();
        trace('board', () => `доска ${boardId.slice(0, 8)}: relay ${mode === 'full' ? 'глубокий обход' : 'первая страница'}`
          + ` — EOSE ${relay.relayCount} из ${new Set(installed.relays).size}, частичных ответов ${relay.partialCount ?? 0}, полнота истории не доказана, событий ${relay.received}, новых ${relay.changed ? 'есть' : 'нет'}`);
        throwIfCanceled(signal);
        // A different consumer (Activity or writer recovery) may have
        // persisted the new events before this poll saw their wire IDs.
        if (relay.changed || mode === 'full' || !projected.current ||
          projected.current.key !== relay.projectionKey || projected.current.snapshot !== snapshotRef.current) {
          await reconcile(installed,signal,attempt);
        } else attempt?.mark('recover','point',{},'skipped');
        setSyncMode('roaming'); setRelayCount(relay.relayCount);
        return;
      }

      // Initial enrollment through the HTTP node. Network never runs under the
      // local storage lock: a slow node must not delay a tap on the board.
      await touchWorkspaceSync(workspaceId).catch(() => null);
      const capabilityPromise = getRoamingAuthorPublicKey()
        .then((authorPublicKey) => provisionRoamingBoard(boardId, authorPublicKey))
        .catch(() => null);
      let coordinatorSnapshot: LocalBoardSnapshot;
      let provisionedCapability: RoamingCapability | null;
      try {
        [coordinatorSnapshot, provisionedCapability] = await Promise.all([
          fetchBoardSnapshot(boardId, workspaceId),
          capabilityPromise,
        ]);
      } catch (error) {
        if (coordinatorUnavailable(error)) {
          nodeUnavailableUntilRef.current = Date.now() + 30_000;
        }
        throw error;
      }
      throwIfCanceled(signal);
      trace('board', () => `доска ${boardId.slice(0, 8)}: снимок с узла, карточек ${coordinatorSnapshot.cards.length};`
        + ` ключ relay ${provisionedCapability ? `выдан (${provisionedCapability.relays.length} relay)` : 'не выдан'}`);
      const merged = await runSerialized(async () => {
        if (provisionedCapability) {
          const previousCapability = roamingCapabilityRef.current;
          const rotated = Boolean(previousCapability && (
            previousCapability.capabilityEpoch !== provisionedCapability.capabilityEpoch
            || previousCapability.boardTag !== provisionedCapability.boardTag
          ));
          if (rotated) await resetRoamingApplyState(boardId);
          await installRoamingCapability(provisionedCapability);
          roamingCapabilityRef.current = provisionedCapability;
          setSyncMode('roaming');
          setRelayCount(0);
        }
        const allOperations = await loadOperationQueue();
        const nextHidden = await reconcileHiddenCardsWithCoordinator(
          boardId,
          coordinatorSnapshot.cards.map((card) => card.id),
        );
        setLocallyHidden(nextHidden);
        const seeded = applyLocalCardVisibility(coordinatorSnapshot, nextHidden);
        nodeUnavailableUntilRef.current = 0;
        const result = await persistServerSnapshot(mergeBoardSnapshots(seeded, null), allOperations);
        applyState(result, allOperations);
        return result;
      });
      if (provisionedCapability?.canWrite) {
        // A first publication of the baseline; the relay is not awaited by the UI.
        void publishBoardSnapshot(provisionedCapability, merged).catch(error => {
          if (signal.aborted) return;
          journalPending.current = true;
          noteResult('send',error,signal);
        });
      }
    } catch (error) {
      failure = error;
    } finally {
      if (signal.aborted) attempt?.mark('attempt','end',{},'canceled');
      else attempt?.finish(failure);
      refreshLock.current = false;
      setRefreshing(false);
      if (!failure && !signal.aborted) setReadError(null);
      noteResult('read',failure,signal);
      const deferred = deferredFullRef.current;
      deferredFullRef.current = null;
      if (deferred) {
        if (signal.aborted) deferred.waiters.forEach(resolve => resolve());
        else void refresh({full:true,trigger:deferred.trigger}).finally(() => deferred.waiters.forEach(resolve => resolve()));
      }
    }
  }, [applyState, boardId, noteResult, reconcile, runSerialized, workspaceId]);

  /** HTTP coordinator path for boards without a key yet. One operation per step. */
  const flushThroughNode = useCallback(async (signal: AbortSignal) => {
    for (;;) {
      throwIfCanceled(signal);
      const next = await runSerialized(async () => {
        let allOperations = await loadOperationQueue();
        const currentSnapshot = snapshotRef.current;
        if (!currentSnapshot) return null;
        const candidates = allOperations
          .filter((operation) => operation.boardId === boardId && hasPendingPublication(operation))
          .sort((left, right) => left.createdAt.localeCompare(right.createdAt));
        for (const current of candidates) {
          const activeEpoch = currentAccessEpoch();
          if ((current.accessEpoch || 1) === activeEpoch) return current;
          const errorText = 'Отложенное изменение относится к отозванному поколению доступа и не будет применено.';
          allOperations = allOperations.map((candidate) => candidate.id === current.id
            ? { ...candidate, status: 'failed', attempts: candidate.attempts + 1, lastError: errorText }
            : candidate);
          await persistBoardAndQueue(currentSnapshot, allOperations);
          applyState(currentSnapshot, allOperations);
          setSendError(errorText);
        }
        return null;
      });
      if (!next) return;
      const capability = await loadRoamingCapability(boardId) || roamingCapabilityRef.current;
      if (capability) {
        roamingCapabilityRef.current = capability;
        return; // Enrollment raced this REST pass; next flush uses the journal.
      }
      if (next.status === 'relay_pending') {
        setSendError('Для восстановления старой очереди нужен сохранённый ключ доски.');
        return;
      }

      // The request runs outside the lock; its result is applied to the latest state.
      type Applied = (snapshot: LocalBoardSnapshot, operations: LocalOperation[]) => {
        snapshot: LocalBoardSnapshot; operations: LocalOperation[];
      };
      let applyRemote: Applied;
      try {
        if (next.kind === 'board.appearance.update') {
          const saved = await updateBoardAppearanceRemote(boardId, next.payload.input);
          applyRemote = (snapshot, operations) => ({
            snapshot: { ...snapshot, appearance: saved, cachedAt: saved.updatedAt || now() },
            operations,
          });
        } else if (next.kind === 'card.create') {
          const created = await createCardRemote(boardId, next.payload.input);
          await moveCardReminder(next.entityId, created.id, created.title);
          applyRemote = (snapshot, operations) => replaceCreatedCard(snapshot, operations, next.entityId, created);
        } else if (next.kind === 'card.update') {
          const updated = await updateCardRemote(next.entityId, next.payload.input);
          applyRemote = (snapshot, operations) => ({ snapshot: replaceCardInSnapshot(snapshot, updated), operations });
        } else if (next.kind === 'card.move') {
          const moved = await moveCardRemote(next.entityId, next.payload.input);
          applyRemote = (snapshot, operations) => ({ snapshot: replaceCardInSnapshot(snapshot, moved), operations });
        } else if (next.kind === 'card.archive') {
          const archived = await archiveCardRemote(next.entityId);
          applyRemote = (snapshot, operations) => ({ snapshot: replaceCardInSnapshot(snapshot, archived), operations });
        } else if (next.kind === 'card.unarchive') {
          const restored = await unarchiveCardRemote(next.entityId);
          applyRemote = (snapshot, operations) => ({ snapshot: replaceCardInSnapshot(snapshot, restored), operations });
        } else if (next.kind === 'card.delete') {
          await deleteCardRemote(next.entityId);
          applyRemote = (snapshot, operations) => ({ snapshot: removeCardFromSnapshot(snapshot, next.entityId), operations });
        } else if (next.kind === 'checklist.create') {
          const created = await createChecklistRemote(next.payload.cardId, next.payload.input);
          applyRemote = (snapshot, operations) => replaceCreatedChecklist(
            snapshot, operations, next.payload.cardId, next.entityId, created);
        } else if (next.kind === 'checklist.update') {
          const updated = await updateChecklistRemote(next.entityId, next.payload.input);
          applyRemote = (snapshot, operations) => ({
            snapshot: replaceChecklist(snapshot, next.payload.cardId, updated), operations,
          });
        } else if (next.kind === 'checklist.delete') {
          await deleteChecklistRemote(next.entityId);
          applyRemote = (snapshot, operations) => ({ snapshot, operations });
        } else if (next.kind === 'checklist.item.create') {
          const created = await createChecklistItemRemote(next.payload.checklistId, next.payload.input);
          applyRemote = (snapshot, operations) => replaceCreatedChecklistItem(
            snapshot, operations, next.payload.cardId, next.entityId, created);
        } else if (next.kind === 'checklist.item.update') {
          const updated = await updateChecklistItemRemote(next.entityId, next.payload.input);
          applyRemote = (snapshot, operations) => ({
            snapshot: replaceChecklistItem(snapshot, next.payload.cardId, updated), operations,
          });
        } else {
          await deleteChecklistItemRemote(next.entityId);
          applyRemote = (snapshot, operations) => ({ snapshot, operations });
        }
      } catch (error) {
        logLine('warn', 'board', `доска ${boardId.slice(0, 8)}: узел не принял ${next.kind} ${next.entityId}:`, error);
        if (coordinatorUnavailable(error)) {
          nodeUnavailableUntilRef.current = Date.now() + 30_000;
          throw new Error('Узел недоступен; для relay требуется первоначальная подготовка доски.');
        }
        const errorText = error instanceof ApiError && error.status === 403
          ? 'Изменение больше не разрешено. Проверьте доступ к пространству.'
          : message(error);
        await runSerialized(async () => {
          const currentSnapshot = snapshotRef.current;
          if (!currentSnapshot) return;
          const allOperations = (await loadOperationQueue()).map((candidate) => candidate.id === next.id
            ? { ...candidate, status: 'failed' as const, attempts: candidate.attempts + 1, lastError: errorText }
            : candidate);
          await persistBoardAndQueue(currentSnapshot, allOperations);
          applyState(currentSnapshot, allOperations);
        });
        setSendError(errorText);
        continue;
      }

      nodeUnavailableUntilRef.current = 0;
      trace('board', () => `доска ${boardId.slice(0, 8)}: узел принял ${next.kind} ${next.entityId}`);
      await runSerialized(async () => {
        const currentSnapshot = snapshotRef.current;
        if (!currentSnapshot) return;
        const applied = applyRemote(currentSnapshot, await loadOperationQueue());
        const remaining = applied.operations.filter((candidate) => candidate.id !== next.id);
        const nextSnapshot = applyOperations(
          applied.snapshot,
          remaining.filter((operation) => operation.boardId === boardId),
        );
        await persistBoardAndQueue(nextSnapshot, remaining);
        applyState(nextSnapshot, remaining);
      });
    }
  }, [applyState, boardId, currentAccessEpoch, runSerialized]);

  const flush = useCallback(async () => {
    if (!isOnlineRef.current || flushLock.current) return;
    const signal = lifecycleRef.current.signal;
    flushLock.current = true;
    setFlushing(true);
    let failure: unknown = null;

    try {
      const installed = await loadRoamingCapability(boardId) || roamingCapabilityRef.current;
      if (!installed) {
        setSendError(null);
        await flushThroughNode(signal);
        return;
      }
      roamingCapabilityRef.current = installed;
      // Commit legacy pending intentions locally; transport never holds the UI storage lock.
      await runSerialized(async () => {
        let local = snapshotRef.current;
        if (!local) return;
        let queue = await loadOperationQueue();
        let changed = false;
        const represented = await serializeReplica(async () => {
          const journal = await loadJournal(installed,local);
          return new Set(journal.events.flatMap(event => [event.eventId,event.payload._replacesLocalOperation]));
        });
        for (const initial of queue.filter(op => op.boardId === boardId && op.status !== 'failed')) {
          throwIfCanceled(signal);
          let operation = queue.find(op => op.id === initial.id)!;
          if ((operation.accessEpoch || 1) !== installed.capabilityEpoch) {
            queue = queue.map(op => op.id === operation.id ? {...op, status:'failed',lastError:'Изменилось поколение доступа; требуется обновлённый capability.'} : op);
            changed = true;
            continue;
          }
          if (represented.has(operation.id)) continue;
          let replacement: {snapshot: LocalBoardSnapshot; operations: LocalOperation[]} | null = null;
          if (operation.kind === 'card.create' && isTemporaryCardId(operation.entityId)) {
            replacement = replaceCreatedCard(local, queue, operation.entityId,
              {...(local.cards.find(card => card.id === operation.entityId) || operation.payload.tempCard),id:Crypto.randomUUID()});
          } else if (operation.kind === 'checklist.create' && isTemporaryChecklistId(operation.entityId)) {
            replacement = replaceCreatedChecklist(local, queue, operation.payload.cardId, operation.entityId,
              {...operation.payload.tempChecklist,id:Crypto.randomUUID()});
          } else if (operation.kind === 'checklist.item.create' && isTemporaryChecklistItemId(operation.entityId)) {
            replacement = replaceCreatedChecklistItem(local, queue, operation.payload.cardId, operation.entityId,
              {...operation.payload.tempItem,id:Crypto.randomUUID()});
          }
          if (replacement) {
            local = replacement.snapshot; queue = replacement.operations; changed = true;
            operation = queue.find(op => op.id === initial.id)!;
          }
          if (canPublishThroughRoaming(operation)) await commitLocalOperation(installed, operation, local, local, true);
        }
        if (changed) {
          await persistBoardAndQueue(local, queue);
          applyState(local, queue);
        }
      });
      try {
        await flushReplicaJournal(installed,signal);
        if (!signal.aborted) {
          journalPending.current = false;
          setSendError(null);
        }
      }
      catch (error) { failure = error; }
      throwIfCanceled(signal);
      await runSerialized(async () => {
        const local = snapshotRef.current;
        if (!local) return;
        const delivered = await publishedOperationIds(installed);
        const before = await loadOperationQueue();
        const queue = before.filter(op => op.boardId !== boardId || !delivered.has(op.id));
        trace('board', () => `доска ${boardId.slice(0, 8)}: relay подтвердил ${before.length - queue.length},`
          + ` ждут отправки ${queue.filter(op => op.boardId === boardId).length}`);
        if (queue.length === before.length) return;
        await persistBoardAndQueue(local, queue);
        applyState(local, queue);
      });
      setSyncMode('roaming'); trace('board', () => `настроено реле ${new Set(installed.relays).size}. OK учитывается для каждого события отдельно`);
    } catch (error) {
      failure = error;
    } finally {
      flushLock.current = false;
      setFlushing(false);
      noteResult('send',failure,signal);
    }
  }, [applyState, boardId, flushThroughNode, noteResult, runSerialized]);

  const flushRef = useRef(flush);
  flushRef.current = flush;
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;

  // Opening a board shows the stored copy at once. Journal recovery and the
  // network never stand between the user and the board, and a change of the
  // network type no longer re-opens the board.
  useEffect(() => {
    const lifecycle = new AbortController();
    lifecycleRef.current = lifecycle;
    const opening = startPullTrace('open','open');
    openTraceRef.current = opening;
    opening?.mark('cache','begin');
    lastFullPullRef.current = 0;
    readRetry.current = {failures:0,at:0};
    sendRetry.current = {failures:0,at:0};
    projected.current = null;
    journalPending.current = false;
    setSendError(null);
    setReadError(null);
    setProof(null);
    setSyncMode('node');
    roamingCapabilityRef.current = null;
    setObservedAttempt(undefined);
    setRecoveryNote('');
    setOpening(true);
    setPreparing(false);
    setHydrated(false);
    snapshotRef.current = null;
    setSnapshot(null);
    let openFailure: unknown = null;
    void Promise.all([
      loadLocalBoardState(boardId),
      loadRoamingCapability(boardId),
      loadLocallyHiddenCards(boardId),
    ]).then(async ([local, capability, hidden]) => {
      if (lifecycle.signal.aborted) return;
      setLocallyHidden(hidden);
      roamingCapabilityRef.current = capability;
      if (capability) {
        setSyncMode('roaming');
        setRelayCount(0);
      }
      const stored = local.snapshot ? applyLocalCardVisibility(local.snapshot, hidden) : null;
      opening?.mark('cache','end',{snapshot:Number(Boolean(stored)),cards:stored?.cards.length ?? 0,queue:local.operations.length},'ok');
      applyState(stored, local.operations, opening);
      setHydrated(true);
      trace('board', () => `доска ${boardId.slice(0, 8)}: открыта, локальная копия `
        + `${stored ? `${stored.cards.length} карточек от ${stored.cachedAt}` : 'нет'}, ключ relay ${capability ? 'есть' : 'нет'},`
        + ` в очереди ${local.operations.filter(op => op.boardId === boardId).length}`);

      if (capability) {
        if (!stored) void prepareEmpty(capability,lifecycle.signal);
        // A crash between journal commit and snapshot write is repaired after the board is visible.
        await yieldToUi();
        await reconcile(capability,lifecycle.signal,opening);
      }
      if (!isOnlineRef.current || lifecycle.signal.aborted) return;
      // The pending-key effect already flushes the UI queue. A journal
      // commit can also survive a crash before that queue was persisted.
      const hasPending = local.operations.some(hasPendingPublication);
      if (!capability && hasPending) await flushRef.current();
      if (journalPending.current && !hasPending) void flushRef.current();
      if (lifecycle.signal.aborted) return;
      await refreshRef.current({ full: true, trigger: 'open' });
    }).catch((error) => {
      openFailure = error;
      if (lifecycle.signal.aborted) return;
      setReadError(message(error));
      setHydrated(true);
    }).finally(() => {
      if (lifecycle.signal.aborted) opening?.finish(new SyncCanceledError());
      else { setOpening(false); opening?.finish(openFailure); }
    });
    return () => {
      lifecycle.abort();
      const pending = renderTraceRef.current;
      if (pending) pending.attempt.mark('react_effect','point',{},'canceled');
      renderTraceRef.current = null;
    };
  }, [applyState, boardId, workspaceId, reconcile, prepareEmpty]);

  // New local work is sent once; a failed attempt waits for the timer and backoff.
  const pending = pendingKey(operations);
  useEffect(() => {
    if (isOnline && hydrated && pending && Date.now() >= sendRetry.current.at) void flushRef.current();
  }, [hydrated, isOnline, pending]);

  useEffect(() => {
    if (!isOnline || !hydrated || !screenActive) return;
    let foreground = AppState.currentState === 'active';
    if (foreground) void checkWriters();
    else trace('recovery',()=>'skip:background');
    const synchronize = (full: boolean, trigger: PullTrigger) => {
      if (!foreground || lifecycleRef.current.signal.aborted) return;
      const now = Date.now();
      const pendingSend = journalPending.current || operationsRef.current.some(
        op => op.boardId === boardId && hasPendingPublication(op));
      // Keep HTTP enrollment serialized with REST operations. A relay ACK,
      // however, never gates incoming work or resets its retry deadline.
      if (pendingSend && (full || now >= sendRetry.current.at)) {
        const sending = flushRef.current();
        if (!roamingCapabilityRef.current) {
          void sending.then(() => {
            if (foreground && (full || Date.now() >= readRetry.current.at))
              void refreshRef.current({full,trigger});
          });
          return;
        }
      }
      if (full || now >= readRetry.current.at) void refreshRef.current({full,trigger});
    };
    const timer = setInterval(() => { void synchronize(false, 'interval'); }, SYNC_INTERVAL_MS);
    const checkTimer = setInterval(() => { if (foreground) void checkWriters(); }, 45_000);
    const subscription = AppState.addEventListener('change', state => {
      foreground = state === 'active';
      if (foreground) { void checkWriters(); void synchronize(true, 'resume'); }
    });
    return () => { foreground = false; clearInterval(timer); clearInterval(checkTimer); subscription.remove(); };
  }, [boardId, hydrated, isOnline, screenActive, networkType, checkWriters]);

  const enqueue = useCallback(async (operation: LocalOperation) => {
    operation = {...operation,actor:{userId:user?.id || null,displayName:user?.displayName || null}};
    if (!canEdit) throw new Error('Гостевой доступ разрешает только чтение доски.');
    const currentSnapshot = snapshotRef.current;
    if (!currentSnapshot) throw new Error('Доска ещё не загружена.');
    await runSerialized(async () => {
      const allOperations = await loadOperationQueue();
      const nextOperations = [...allOperations, operation];
      const nextSnapshot = applyOperation(snapshotRef.current || currentSnapshot, operation);
      const capability = await loadRoamingCapability(boardId) || roamingCapabilityRef.current;
      if (capability && canPublishThroughRoaming(operation)) {
        await commitLocalOperation(capability, operation, nextSnapshot, snapshotRef.current || currentSnapshot);
      }
      await persistBoardAndQueue(nextSnapshot, nextOperations);
      applyState(nextSnapshot, nextOperations);
      trace('board', () => `доска ${boardId.slice(0, 8)}: изменение ${operation.kind} ${operation.entityId} записано на телефоне`
        + ` (${capability && canPublishThroughRoaming(operation) ? 'журнал relay' : 'очередь узла'})`);
    });
    sendRetry.current.at = 0;
  }, [applyState, boardId, canEdit, runSerialized, user]);

  const retryFailed = useCallback(async () => {
    const currentSnapshot = snapshotRef.current;
    if (!currentSnapshot) return;
    await runSerialized(async () => {
      const allOperations = await loadOperationQueue();
      const next = allOperations.map((operation) =>
        operation.boardId === boardId && operation.status === 'failed'
          ? { ...operation, status: 'pending' as const, lastError: null }
          : operation);
      const latestSnapshot = snapshotRef.current || currentSnapshot;
      await persistBoardAndQueue(latestSnapshot, next);
      applyState(latestSnapshot, next);
    });
    nodeUnavailableUntilRef.current = 0;
    sendRetry.current.at = 0;
    await flush();
  }, [applyState, boardId, flush, runSerialized]);

  const manualRefresh = useCallback(async () => {
    readRetry.current.at = 0;
    sendRetry.current.at = 0;
    if (roamingCapabilityRef.current && (pending || journalPending.current)) void flush();
    const cap = roamingCapabilityRef.current;
    await Promise.all([cap && prepareEmpty(cap,lifecycleRef.current.signal),
      checkWriters(), refresh({ full: true, trigger: 'manual' })]);
  }, [checkWriters,flush,pending,refresh,prepareEmpty]);

  const pendingCount = operations.filter((operation) => operation.status === 'pending').length;
  const relayPendingCount = operations
    .filter((operation) => operation.status === 'relay_pending').length;
  const failedCount = operations.filter((operation) => operation.status === 'failed').length;

  return useMemo(() => ({
    snapshot,
    hydrated,
    opening: !snapshot && (opening || preparing || refreshing || recoveryNote === 'идёт проверка'),
    refreshing,
    flushing,
    pendingCount,
    relayPendingCount,
    failedCount,
    canEdit,
    syncMode,
    oldestWriterAt: proof?.oldest,
    relayCount,
    recoveryNote,
    recoveryStatus,
    lastError,
    refresh: manualRefresh,
    retryFailed,
    createCard: async (input) => {
      if (!snapshotRef.current) throw new Error('Доска ещё не загружена.');
      const createdAt = now();
      const tempCard = createTemporaryCard({
        id: roamingCapabilityRef.current
          ? Crypto.randomUUID()
          : `local-card-${Crypto.randomUUID()}`,
        boardId,
        columnId: input.columnId,
        title: input.title,
        description: input.description,
        priority: input.priority,
        cards: snapshotRef.current.cards,
        now: createdAt,
      });
      await enqueue({
        ...operationBase(boardId, tempCard.id, currentAccessEpoch()),
        createdAt,
        kind: 'card.create',
        payload: { input, tempCard },
      });
      return tempCard;
    },
    updateAppearance: async (input) => {
      const current = snapshotRef.current;
      if (!current) throw new Error('Доска ещё не загружена.');
      const timestamp = now();
      await enqueue({
        ...operationBase(boardId, boardId, currentAccessEpoch()),
        createdAt: timestamp,
        kind: 'board.appearance.update',
        payload: {
          input,
          optimistic: {
            ...current.appearance,
            ...input,
            wallpaper: input.wallpaper || current.appearance.wallpaper,
            customProperties: input.customProperties || current.appearance.customProperties,
            isCustomized: true,
            updatedAt: timestamp,
          },
        },
      });
    },
    updateCard: async (cardId, input) => enqueue({
      ...operationBase(boardId, cardId, currentAccessEpoch()),
      kind: 'card.update',
      payload: { input },
    }),
    moveCard: async (cardId, targetColumnId, position) => {
      const current = snapshotRef.current;
      if (!current) throw new Error('Доска ещё не загружена.');
      await enqueue({
        ...operationBase(boardId, cardId, currentAccessEpoch()),
        kind: 'card.move',
        payload: {
          input: {
            targetColumnId,
            position: position ?? nextCardPosition(current, targetColumnId, cardId),
          },
        },
      });
    },
    archiveCard: async (cardId) => enqueue({
      ...operationBase(boardId, cardId, currentAccessEpoch()),
      kind: 'card.archive',
      payload: {},
    }),
    unarchiveCard: async (cardId) => enqueue({
      ...operationBase(boardId, cardId, currentAccessEpoch()),
      kind: 'card.unarchive',
      payload: {},
    }),
    deleteCard: async (cardId) => {
      const current = snapshotRef.current;
      if (!current) return;
      const card = current.cards.find((candidate) => candidate.id === cardId);
      if (!card) return;
      const allOperations = await loadOperationQueue();
      const isUnsyncedCreate = allOperations.some((operation) =>
        operation.kind === 'card.create' && operation.entityId === cardId && !roamingCapabilityRef.current);
      if (!isUnsyncedCreate) {
        if (!roamingCapabilityRef.current && allOperations.some((operation) => operationAffectsCard(operation, cardId))) {
          throw new Error('Сначала дождитесь синхронизации изменений этой карточки.');
        }
        await enqueue({
          ...operationBase(boardId, cardId, currentAccessEpoch()),
          kind: 'card.delete',
          payload: { card },
        });
        return;
      }
      await runSerialized(async () => {
        const latestOperations = await loadOperationQueue();
        const nextOperations = latestOperations.filter((operation) =>
          !operationAffectsCard(operation, cardId));
        const nextSnapshot = removeCardFromSnapshot(
          snapshotRef.current || current,
          cardId,
        );
        await persistBoardAndQueue(nextSnapshot, nextOperations);
        applyState(nextSnapshot, nextOperations);
      });
    },
    locallyHiddenCards: locallyHidden.map((value) => value.card),
    hideCardLocally: async (cardId) => {
      const current = snapshotRef.current;
      if (!current) return;
      const allOperations = await loadOperationQueue();
      if (allOperations.some((operation) => operationAffectsCard(operation, cardId))) {
        throw new Error('Сначала дождитесь синхронизации изменений этой карточки.');
      }
      await runSerialized(async () => {
        const result = await hideCardOnThisDevice(
          boardId,
          snapshotRef.current || current,
          cardId,
        );
        setLocallyHidden(result.hidden);
        await persistBoardAndQueue(result.snapshot, allOperations);
        applyState(result.snapshot, allOperations);
      });
    },
    restoreCardLocally: async (cardId) => {
      const current = snapshotRef.current;
      if (!current) return;
      await runSerialized(async () => {
        const allOperations = await loadOperationQueue();
        const result = await restoreCardOnThisDevice(
          boardId,
          snapshotRef.current || current,
          cardId,
        );
        setLocallyHidden(result.hidden);
        await persistBoardAndQueue(result.snapshot, allOperations);
        applyState(result.snapshot, allOperations);
      });
      if (isOnline) void refresh();
    },
    mergeCoordinatorCard: async (card) => {
      const current = snapshotRef.current;
      if (!current) return;
      await runSerialized(async () => {
        const allOperations = await loadOperationQueue();
        const nextSnapshot = applyOperations(
          replaceCardInSnapshot(snapshotRef.current || current, card),
          allOperations.filter((operation) => operation.boardId === boardId),
        );
        await persistBoardAndQueue(nextSnapshot, allOperations);
        applyState(nextSnapshot, allOperations);
      });
    },
    getCardChecklists: (cardId) => snapshotRef.current?.checklistsByCardId[cardId] || [],
    createChecklist: async (cardId, title) => {
      const current = snapshotRef.current;
      if (!current) throw new Error('Доска ещё не загружена.');
      const createdAt = now();
      const tempChecklist = createTemporaryChecklist({
        id: roamingCapabilityRef.current
          ? Crypto.randomUUID()
          : `local-checklist-${Crypto.randomUUID()}`,
        cardId,
        title,
        checklists: current.checklistsByCardId[cardId] || [],
        now: createdAt,
      });
      await enqueue({
        ...operationBase(boardId, tempChecklist.id, currentAccessEpoch()),
        createdAt,
        kind: 'checklist.create',
        payload: {
          cardId,
          input: { title, position: tempChecklist.position },
          tempChecklist,
        },
      });
    },
    updateChecklist: async (cardId, checklistId, title) => enqueue({
      ...operationBase(boardId, checklistId, currentAccessEpoch()),
      kind: 'checklist.update',
      payload: { cardId, input: { title } },
    }),
    deleteChecklist: async (cardId, checklistId) => enqueue({
      ...operationBase(boardId, checklistId, currentAccessEpoch()),
      kind: 'checklist.delete',
      payload: { cardId },
    }),
    createChecklistItem: async (cardId, checklistId, title) => {
      const current = snapshotRef.current;
      if (!current) throw new Error('Доска ещё не загружена.');
      const checklist = (current.checklistsByCardId[cardId] || [])
        .find((candidate) => candidate.id === checklistId);
      if (!checklist) throw new Error('Чек-лист не найден.');
      const createdAt = now();
      const tempItem = createTemporaryChecklistItem({
        id: roamingCapabilityRef.current
          ? Crypto.randomUUID()
          : `local-checklist-item-${Crypto.randomUUID()}`,
        checklistId,
        title,
        items: checklist.items,
        now: createdAt,
      });
      await enqueue({
        ...operationBase(boardId, tempItem.id, currentAccessEpoch()),
        createdAt,
        kind: 'checklist.item.create',
        payload: {
          cardId,
          checklistId,
          input: { title, position: tempItem.position },
          tempItem,
        },
      });
    },
    updateChecklistItem: async (cardId, checklistId, itemId, input) => enqueue({
      ...operationBase(boardId, itemId, currentAccessEpoch()),
      kind: 'checklist.item.update',
      payload: { cardId, checklistId, input },
    }),
    deleteChecklistItem: async (cardId, checklistId, itemId) => enqueue({
      ...operationBase(boardId, itemId, currentAccessEpoch()),
      kind: 'checklist.item.delete',
      payload: { cardId, checklistId },
    }),
    toggleChecklistItem: async (cardId, checklistId, itemId, isDone) => enqueue({
      ...operationBase(boardId, itemId, currentAccessEpoch()),
      kind: 'checklist.item.update',
      payload: {
        cardId,
        checklistId,
        input: { isDone },
      },
    }),
    cardOperationState: (cardId) => {
      const related = operations.filter((operation) =>
        operationAffectsCard(operation, cardId));
      if (related.some((operation) => operation.status === 'failed')) return 'failed';
      if (related.some(hasPendingPublication)) return 'pending';
      return null;
    },
  }), [
    applyState,
    boardId,
    canEdit,
    currentAccessEpoch,
    enqueue,
    failedCount,
    flushing,
    hydrated,
    opening,
    preparing,
    isOnline,
    lastError,
    locallyHidden,
    manualRefresh,
    operations,
    proof?.oldest,
    pendingCount,
    relayPendingCount,
    relayCount,
    recoveryNote,
    recoveryStatus,
    refresh,
    refreshing,
    retryFailed,
    runSerialized,
    snapshot,
    syncMode,
  ]);
}
