import {mergeStructure,readStructure} from './structure';
import { sha256 } from '@noble/hashes/sha2.js';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils.js';
import { verifyEvent, type Event } from 'nostr-tools/pure';
import { throwIfCanceled, UI_SLICE_MS, yieldToUi } from '../../shared/lib/uiBudget';
import type { LocalBoardSnapshot } from '../localFirst/model';
import { defaultBoardAppearance } from '../appearance/boardTheme';
import { ringWriters } from '../ring/writers';
import { decodeBoardKey, deriveBoardTag, openRoamingEvent } from './codec';
import { loadJournal, mergeJournal, projectForScreen, saveJournal, serializeReplica } from './journal';
import { trace, logLine, isJournalDebugMode } from '../../shared/errorReport/journal';
import { fetchRecoveryRecords, type RecoveryMark, RecoveryNoReply } from './nostrRelay';
import { loadRoamingCapability } from './storage';
import { ROAMING_PROTOCOL_VERSION, type RoamingBoardEvent, type RoamingCapability } from './types';

const fail = () => new Error('Неполный или несовместимый набор восстановления. Локальная копия сохранена.');
const uuid = (id: unknown) => typeof id === 'string' && /^[a-f\d]{8}-(?:[a-f\d]{4}-){3}[a-f\d]{12}$/i.test(id);
const positive = (n: number) => Number.isSafeInteger(n) && n > 0;
const sorted = <T extends {id: string}>(items: T[]) => [...items].sort((a,b) => a.id.localeCompare(b.id));
const date = (x?: string | null) => x ? Date.parse(x) : null;

// Compare only the named user-visible scope, never HTTP timestamps, history or receipt counts.
export function recoveryDigest(s: LocalBoardSnapshot) {
  const value = [
    s.workspaceId, s.board.id, s.board.name,
    sorted(s.columns).map(c => [c.id,c.name,c.position]),
    sorted(s.cards).map(c => [c.id,c.boardId,c.columnId,c.parentCardId,c.title,c.description,
      c.priority,c.position,date(c.startAt),date(c.dueAt),c.isArchived,
      sorted(s.checklistsByCardId[c.id] || []).map(h => [h.id,h.cardId,h.title,h.position,
        sorted(h.items).map(i => [i.id,i.checklistId,i.title,i.isDone,i.position])])]),
  ];
  return bytesToHex(sha256(utf8ToBytes(JSON.stringify(value))));
}

function scope(e: RoamingBoardEvent, cap: RoamingCapability) {
  return e.protocolVersion === ROAMING_PROTOCOL_VERSION && e.workspaceId === cap.workspaceId &&
    e.boardId === cap.boardId && e.capabilityEpoch === cap.capabilityEpoch && uuid(e.eventId) &&
    uuid(e.entityId) && uuid(e.replicaId) && positive(e.replicaSeq) && positive(e.logicalClock) &&
    Array.isArray(e.fieldMask) && e.payload && typeof e.payload === 'object';
}

function validate(bundle: RoamingBoardEvent, cap: RoamingCapability) {
  if (!scope(bundle,cap) || (bundle.operation as string) !== 'board.recovery/1' ||
    bundle.entityType !== 'board' || bundle.entityId !== cap.boardId) throw fail();
  const goal = bundle.payload.goal as LocalBoardSnapshot;
  const facts = bundle.payload.facts as RoamingBoardEvent[];
  if (goal.workspaceId !== cap.workspaceId || goal.board.id !== cap.boardId ||
    goal.board.workspaceId !== cap.workspaceId || !Array.isArray(facts) ||
    !goal.columns.every(c => uuid(c.id) && c.boardId === cap.boardId) ||
    !goal.cards.every(c => uuid(c.id) && c.boardId === cap.boardId)) throw fail();
  if (new Set(goal.columns.map(c=>c.id)).size !== goal.columns.length ||
    new Set(goal.cards.map(c=>c.id)).size !== goal.cards.length) throw fail();
  let last = 0;
  const ids = new Set<string>();
  for (const e of facts) {
    if (!scope(e,cap) || e.replicaId !== bundle.replicaId || e.replicaSeq <= last ||
      e.replicaSeq >= bundle.replicaSeq || ids.has(e.eventId) || e.payload._replacesLocalOperation ||
      e.payload.fieldVersions || !e.fieldMask.every(x => typeof x === 'string')) throw fail();
    last = e.replicaSeq;
    ids.add(e.eventId);
    if (e.operation === 'board.appearance.put') {
      if (e.entityType !== 'board' || e.entityId !== cap.boardId ||
        (e.payload.appearance as {boardId:string}).boardId !== cap.boardId) throw fail();
    } else {
      if (e.entityType !== 'card') throw fail();
      if (e.operation === 'card.delete') continue;
      const card = e.payload.card as LocalBoardSnapshot['cards'][number];
      if (e.operation !== 'card.put' || card.id !== e.entityId || card.boardId !== cap.boardId ||
        !uuid(card.columnId) || typeof card.title !== 'string' || !Number.isFinite(card.position) ||
        (card.parentCardId && (!uuid(card.parentCardId) || card.parentCardId === card.id))) throw fail();
      const delta = e.payload.checklistDelta as Record<string,unknown> | undefined;
      if (delta && (delta.cardId !== card.id || !uuid(delta.itemId || delta.checklistId) ||
        !['checklist.put','checklist.delete','checklist_item.put','checklist_item.delete'].includes(String(delta.kind)))) throw fail();
    }
  }
  return {goal, facts, digest: recoveryDigest(goal)};
}

function canonical(x: unknown): string {
  if (Array.isArray(x)) return '[' + x.map(canonical).join(',') + ']';
  if (!x || typeof x !== 'object') return JSON.stringify(x);
  const fields = x as Record<string,unknown>;
  return '{' + Object.keys(fields).sort().map(k => JSON.stringify(k)+':'+canonical(fields[k])).join(',') + '}';
}

async function unpack(head: Event, cap: RoamingCapability, signal: AbortSignal|undefined, mark: RecoveryMark, direct?: Event[]) {
  const {v,ids} = JSON.parse(head.content) as {v:number;ids:string[]};
  if (v !== 1 || !Array.isArray(ids) || !ids.length || ids.length > 128 ||
    new Set(ids).size !== ids.length || !ids.every(id => typeof id === 'string' && /^[a-f0-9]{64}$/.test(id))) throw fail();
  mark('manifest',{expected:ids.length});
  const pages = new Map<string,string>();
  for (let i=0; i<ids.length; i+=32) {
    const batch = ids.slice(i,i+32);
    let missing = batch;
    // A relay may cap a response below limit. Only request missing IDs and
    // require strict progress on each round.
    while (missing.length) {
      throwIfCanceled(signal);
      const received = direct ? direct.filter(p=>missing.includes(p.id)) : await fetchRecoveryRecords(cap.relays, {
        kinds:[cap.eventKind],authors:[head.pubkey],ids:missing,'#d':[cap.boardTag+'.r1.p'],limit:missing.length,
      },signal,mark);
      for (const page of received) pages.set(page.id,page.content);
      const remaining = missing.filter(id => !pages.has(id));
      if (remaining.length === missing.length) throw fail();
      missing = remaining;
    }
  }
  const bundle = openRoamingEvent(ids.map(id => pages.get(id)).join(''),decodeBoardKey(cap.boardKey),cap.boardTag);
  return {...validate(bundle,cap),bundle};
}

async function permitted(cap: RoamingCapability) {
  return new Set([...cap.writerPublicKeys, ...await ringWriters()].map(k => k.toLowerCase()));
}

// Same convention as Web recovery.rs. Hash UUIDv7 in full, including its random suffix.
export const recoveryAlias = (value:string) => bytesToHex(sha256(utf8ToBytes(value))).slice(0,16);
let serial = 0;
export class NoWriterHead extends Error {}

export async function recoverFromWriters(cap: RoamingCapability, current: LocalBoardSnapshot|null, signal?: AbortSignal, onAttempt?:(id:number)=>void,direct?: Event[]) {
  const attempt = ++serial;
  const start = Date.now();
  onAttempt?.(attempt);
  const scope = {attempt,board:recoveryAlias(cap.boardId),epoch:cap.capabilityEpoch};
  const mark: RecoveryMark = (stage,counts) => trace('recovery',()=>JSON.stringify({...scope,stage,...counts}));
  mark('start',{relays:cap.relays.length,columns:current?.columns.length ?? 0});
  try {
    const result = await collectWriters(cap,current,signal,mark,direct);
    logLine(result.incomplete?'warn':'info','recovery',JSON.stringify({...scope,ms:Date.now()-start,
      outcome:result.incomplete?'partial':'read',writers:result.targets.length}));
    return result;
  } catch (error) {
    const outcome = signal?.aborted?'cancelled':error instanceof RecoveryNoReply?'no_reply':
      error instanceof NoWriterHead?'no_head':'invalid_or_unavailable';
    logLine(signal?.aborted?'info':'warn','recovery',JSON.stringify({...scope,ms:Date.now()-start,outcome}));
    throw error;
  }
}

const legacyReads = new Set<string>();
const inspected = new Map<string,number>();
function allowInspection(id:string) {
  const now=Date.now();
  if (legacyReads.size>=2 || legacyReads.has(id) || (inspected.get(id) ?? 0)>now) return false;
  inspected.delete(id);
  if (inspected.size>=128) inspected.delete(inspected.keys().next().value!);
  inspected.set(id,now+60_000);
  return true;
}
async function inspectLegacy(head:Event, cap:RoamingCapability, known:{seq:number;digest:string},
  signal:AbortSignal|undefined, mark:RecoveryMark) {
  try {
    const {bundle,facts,goal,digest} = await unpack(head,cap,signal,mark);
    throwIfCanceled(signal);
    if (digest !== known.digest || bundle.replicaSeq !== known.seq) throw fail();
    mark('cached-verified',{seq:known.seq,ref_id:recoveryAlias(bundle.eventId),
      columns:goal.columns.length,cards:goal.cards.length,facts:facts.length});
  } catch {
    mark('cached-unavailable',{seq:known.seq,reason:signal?.aborted?'cancelled':'unverified'});
  } finally {
    legacyReads.delete(head.id);
  }
}

async function collectWriters(cap: RoamingCapability, current: LocalBoardSnapshot|null, signal: AbortSignal|undefined, record:RecoveryMark,direct?:Event[]) {
  const mark = record;
  if (deriveBoardTag(decodeBoardKey(cap.boardKey),cap.boardId) !== cap.boardTag ||
    cap.protocolVersion !== ROAMING_PROTOCOL_VERSION || cap.formatVersion !== 1 || !positive(cap.capabilityEpoch)) throw fail();
  const writers = await permitted(cap);
  // A shared limit lets a noisy writer evict every other writer. Scope the
  // request itself, then enforce author and signature locally as before.
  const authors=[...writers].filter(k=>/^[a-f0-9]{64}$/.test(k));
  const heads:Event[]=[];
  let unavailable=0;
  if(direct){
    if(!Array.isArray(direct)||direct.length<2||direct.length>129)throw fail();
    const head=direct[direct.length-1]!;
    if(!writers.has(head.pubkey))throw fail();
    for(const frame of direct){
      throwIfCanceled(signal);
      const tag=cap.boardTag+(frame===head?'.r1':'.r1.p');
      if(frame.kind!==cap.eventKind||frame.pubkey!==head.pubkey||frame.content.length>32768||
         frame.tags.find(t=>t[0]==='d')?.[1]!==tag||!verifyEvent(frame))throw fail();
      await yieldToUi();
    }
    heads.push(head);
  } else for(let offset=0;offset<authors.length;offset+=3) {
    throwIfCanceled(signal);
    await Promise.all(authors.slice(offset,offset+3).map(async author=>{
      const scoped:RecoveryMark=(stage,fields)=>mark(stage,{...fields,author:recoveryAlias(author)});
      try {
        heads.push(...await fetchRecoveryRecords(cap.relays,{
          kinds:[cap.eventKind], authors:[author], '#d':[cap.boardTag+'.r1'], limit:16,
        },signal,scoped));
      } catch(error) {
        throwIfCanceled(signal);
        if (!(error instanceof RecoveryNoReply)) throw error;
        unavailable++;
      }
    }));
  }
  if (!heads.length && unavailable) throw new RecoveryNoReply('Нет ответа реле для сверки.');
  const latest = new Map<string,Event>();
  for (const head of heads.sort((a,b) => b.created_at-a.created_at || b.id.localeCompare(a.id))) {
    const reason = !writers.has(head.pubkey) ? 'not_allowed' : latest.has(head.pubkey) ? 'older' : 'selected';
    mark('candidate',{author:recoveryAlias(head.pubkey),head:recoveryAlias(head.id),at:head.created_at,reason});
    if (reason === 'selected') latest.set(head.pubkey,head);
  }
  mark('authors',{allowed:writers.size,selected:latest.size});
  if (!latest.size) throw new NoWriterHead('Нет доступной копии автора.');
  const targets: string[] = [];
  let incomplete = unavailable > 0;
  let failure:unknown;
  for (const head of latest.values()) {
    const context = {author:recoveryAlias(head.pubkey),head:recoveryAlias(head.id)};
    const mark:RecoveryMark = (name,fields)=>record(name,{...context,...fields});
    let stage='journal';
    throwIfCanceled(signal);
    try {
      const known = await serializeReplica(async () => (await loadJournal(cap,current)).recovery?.[head.pubkey]);
      if (known?.head === head.id) {
        mark('cached',{seq:known.seq,...(known.goal ?? {metadata:'unknown'})});
        targets.push(known.digest);
        // Only a debug export needs the missing dimensions on pre-r107 journals.
        // Never block a current writer, replace a goal or replay facts for this read.
        if (!direct && !known.goal && isJournalDebugMode() && allowInspection(head.id)) {
          legacyReads.add(head.id);
          void inspectLegacy(head,cap,known,signal,mark);
        }
        continue;
      }
      stage='manifest-pages-validate';
      const {bundle,facts,goal,digest} = await unpack(head,cap,signal,mark,direct);
      const dimensions = {ref_id:recoveryAlias(bundle.eventId),columns:goal.columns.length,cards:goal.cards.length,facts:facts.length};
      mark('validated',{seq:bundle.replicaSeq,...dimensions});
      stage='merge';
      await serializeReplica(async () => {
        const active = await loadRoamingCapability(cap.boardId);
        if (!active || active.capabilityEpoch !== cap.capabilityEpoch || active.boardKey !== cap.boardKey ||
          active.workspaceId !== cap.workspaceId || !(await permitted(active)).has(head.pubkey)) throw fail();
        const journal = await loadJournal(cap,current);
        const previous = journal.recovery?.[head.pubkey];
        if (previous?.head === head.id) { mark('skip',{reason:'concurrent_commit'}); return; }
        if (previous && previous.seq >= bundle.replicaSeq) {
          mark('skip',{reason:'non_increasing_seq',previous:previous.seq,seq:bundle.replicaSeq});
          throw fail();
        }
        const existing = new Map(journal.events.map(e => [e.eventId,e]));
        let slice = Date.now();
        for (const e of facts) {
          if (Date.now() - slice >= UI_SLICE_MS) {
            await yieldToUi();
            throwIfCanceled(signal);
            slice = Date.now();
          }
          const old = existing.get(e.eventId);
          if (old && canonical(old) !== canonical(e)) throw fail();
        }
        // Never replace a local board or derive deletions from the goal.
        // Only borrow missing column definitions and a shell for an empty replica.
        const seed = journal.seed ?? (await projectForScreen(journal,signal)).snapshot ?? {
          schemaVersion:6 as const, workspaceId:cap.workspaceId, board:goal.board, columns:[],
          cards:[],checklistsByCardId:{},cachedAt:goal.cachedAt,lastServerRefreshAt:null,
          checklistsHydratedAt:null,appearance:defaultBoardAppearance(cap.boardId),
        };
        if (seed.board.id !== cap.boardId || seed.workspaceId !== cap.workspaceId) throw fail();
        const change=readStructure(bundle.payload.structure,goal,head.pubkey,bundle.replicaId);
        const structured=mergeStructure(journal,seed,goal,change);
        const next = mergeJournal(structured,facts);
        const columns=structured.seed!.columns;
        mark('structure',{revision:change?.revision ?? 0,removed:change?.removed.length ?? 0,
          policy:!change?'legacy':structured.structure===change?'advanced':'retained'});
        next.recovery = {...journal.recovery,[head.pubkey]:{head:head.id,seq:bundle.replicaSeq,digest,goal:dimensions}};
        stage='projection';
        const view = (await projectForScreen(next,signal)).snapshot;
        mark(stage,{seed:seed.columns.length,merged:columns.length,visible:view?.columns.length ?? 0,cards:view?.cards.length ?? 0});
        if (!view || view.cards.some(c => c.boardId !== cap.boardId ||
          !view.columns.some(col => col.id === c.columnId) ||
          (c.parentCardId && !view.cards.some(p => p.id === c.parentCardId)))) throw fail();
        const identities = new Set<string>();
        const parents = new Map(view.cards.map(c => [c.id,c.parentCardId]));
        for (const c of view.cards) {
          const seen = new Set<string>();
          let id: string | null | undefined = c.id;
          while (id) {
            if (seen.has(id)) throw fail();
            seen.add(id);
            id = parents.get(id);
          }
          for (const list of view.checklistsByCardId[c.id] || []) {
            if (list.cardId !== c.id || identities.has(list.id)) throw fail();
            identities.add(list.id);
            for (const item of list.items) {
              if (item.checklistId !== list.id || identities.has(item.id)) throw fail();
              identities.add(item.id);
            }
          }
        }
        throwIfCanceled(signal);
        const live = await loadRoamingCapability(cap.boardId);
        if (!live || live.capabilityEpoch !== cap.capabilityEpoch || live.boardKey !== cap.boardKey ||
          live.workspaceId !== cap.workspaceId || !(await permitted(live)).has(head.pubkey)) throw fail();
        throwIfCanceled(signal);
        stage='commit';
        await saveJournal(cap.boardId,next);
        mark(stage,{seq:bundle.replicaSeq,pending:next.pending.length});
      });
      targets.push(digest);
    } catch (error) {
      throwIfCanceled(signal);
      mark('failed',{phase:stage});
      failure=error;
      incomplete=true;
    }
  }
  if (!targets.length) throw failure instanceof RecoveryNoReply ? failure : fail();
  const stamps = Array.from(latest.values(), h => h.created_at);
  return {targets,incomplete, oldest: stamps.length ? Math.min(...stamps) : undefined};
}
