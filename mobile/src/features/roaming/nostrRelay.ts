import { relaySocket, penalize } from './relayPool';
import type { Event as NostrEvent, Filter } from 'nostr-tools';
import { finalizeEvent, verifyEvent } from 'nostr-tools/pure';

import type { PullTrace, PullOutcome } from '../../shared/debug/pullTrace';
import { trace } from '../../shared/errorReport/journal';
import { SyncCanceledError, mapInSlices, throwIfCanceled, yieldToUi, UI_SLICE_MS } from '../../shared/lib/uiBudget';

/**
 * Three deadlines instead of one 8 s budget (2026-10-22, er-01235c9feb389f7a):
 * in mobile data the TLS handshake alone ate most of the 8 s, and a relay that
 * was still streaming a full board history counted as silent.
 */
/** Opening the socket: DNS, TCP and TLS. */
export const RELAY_OPEN_TIMEOUT_MS = 10_000;
/** After the socket opened: longest silence between two frames. */
export const RELAY_QUIET_TIMEOUT_MS = 8_000;
/** Whole exchange with one relay, opening included. */
export const RELAY_TOTAL_TIMEOUT_MS = 30_000;

function withRelay<T>(
  url: string,
  run: (socket: WebSocket, finish: (value: T) => void, fail: (reason: unknown, outcome?: PullOutcome) => void, progress: () => void) => void,
  observe?: (outcome: PullOutcome, frames: number, opened: boolean) => void,
  signal?: AbortSignal | null,
  write=false,
) {
  return new Promise<T>((resolve, reject) => {
    throwIfCanceled(signal);
    let settled = false;
    let opened = false;
    let frames = 0;
    let socket: WebSocket;
    try { socket = relaySocket(url,write); } catch (error) {
      observe?.('socket_error', 0, false);
      reject(error);
      return;
    }
    const stop = () => {
      settled = true;
      clearTimeout(quiet);
      clearTimeout(total);
      signal?.removeEventListener('abort',cancel);
      try { socket.close(); } catch { /* A closed native handle cannot block settlement. */ }
    };
    const finish = (value: T) => {
      if (settled) return;
      stop();
      observe?.('eose', frames, opened);
      resolve(value);
    };
    const fail = (reason: unknown, outcome: PullOutcome = 'handler_error') => {
      if (settled) return;
      stop();
      observe?.(outcome, frames, opened);
      reject(reason instanceof Error ? reason : new Error(`Релей ${url} недоступен.`));
    };
    // The opening deadline cannot identify the cause.
    let quiet = setTimeout(() => fail(new Error(
      `Релей ${url} не открыл соединение за ${RELAY_OPEN_TIMEOUT_MS / 1000} с: этап открытия WebSocket, причина не установлена.`), 'open_timeout'), RELAY_OPEN_TIMEOUT_MS);
    const total = setTimeout(() => fail(new Error(opened
      ? `Релей ${url} отвечал, но не закончил за ${RELAY_TOTAL_TIMEOUT_MS / 1000} с (сообщений: ${frames}).`
      : `Релей ${url} не открыл соединение за ${RELAY_TOTAL_TIMEOUT_MS / 1000} с: этап открытия WebSocket, причина не установлена.`), 'total_timeout'), RELAY_TOTAL_TIMEOUT_MS);
    const cancel = () => fail(new SyncCanceledError(), 'canceled');
    signal?.addEventListener('abort',cancel);
    const waitQuietly = () => {
      clearTimeout(quiet);
      quiet = setTimeout(() => fail(new Error(frames
        ? `Релей ${url} замолчал на ${RELAY_QUIET_TIMEOUT_MS / 1000} с, не закончив ответ (сообщений: ${frames}).`
        : `Релей ${url} открыл соединение, но не ответил за ${RELAY_QUIET_TIMEOUT_MS / 1000} с.`), 'quiet_timeout'), RELAY_QUIET_TIMEOUT_MS);
    };
    socket.onerror = () => fail(new Error(`${opened ? 'Ошибка обмена с' : 'Ошибка открытия'} ${url}.`), 'socket_error');
    socket.onclose = () => fail(new Error(`Релей ${url} закрыл соединение до ответа.`), 'closed');
    socket.onopen = () => {
      if (settled) return;
      opened = true;
      waitQuietly();
      try {
        run(socket, finish, fail, waitQuietly);
      } catch (error) {
        fail(new Error('Ошибка обработки сообщения реле.'));
        return;
      }
      // Only matching events extend the silence budget. The total deadline stays fixed.
      const handle = socket.onmessage;
      socket.onmessage = (message) => {
        if (settled) return;
        frames += 1;
        handle?.call(socket, message);
      };
    };
  });
}

// Relay prose may contain reflected user data. Keep only a known NIP-01 category.
export function relayReason(value:unknown) {
  return typeof value === 'string'
    ? /^(duplicate|pow|blocked|rate-limited|invalid|error|auth-required|restricted):/i.exec(value)?.[1]?.toLowerCase() ?? 'other'
    : 'unknown';
}

async function publishOne(url: string, event: NostrEvent) {
  return withRelay<string>(url, (socket, finish, fail) => {
    socket.onmessage = (message) => {
      try {
        const frame = JSON.parse(String(message.data)) as unknown[];
        if (!Array.isArray(frame)) return;
        if (frame[0] === 'AUTH' || frame[0] === 'NOTICE') {
          const kind = frame[0];
          trace('relay', () => kind === 'AUTH' ? 'AUTH · запрос авторизации' : 'NOTICE · уведомление реле');
          return;
        }
        if (frame[0] !== 'OK' || frame[1] !== event.id) return;
        if (frame[2] === true) finish(url);
        else { penalize(url,relayReason(frame[3])); fail(new Error(`Релей ${url} отклонил событие (OK=false, ${relayReason(frame[3])}).`)); }
      } catch (error) {
        fail(new Error('Ошибка обработки сообщения реле.'));
      }
    };
    socket.send(JSON.stringify(['EVENT', event]));
  },undefined,undefined,true);
}

function matchesFilter(event: NostrEvent, filter: Filter) {
  return Boolean(event && typeof event === 'object' && typeof event.id === 'string'
    && Array.isArray(event.tags)
    && (!filter.ids || filter.ids.includes(event.id))
    && (!filter.authors || filter.authors.includes(event.pubkey))
    && (!filter.kinds || filter.kinds.includes(event.kind))
    && (!filter['#d'] || event.tags.some(tag => tag[0] === 'd' && tag[1] !== undefined && filter['#d']!.includes(tag[1])))
    && (!filter['#p'] || event.tags.some(tag => tag[0] === 'p' && tag[1] !== undefined && filter['#p']!.includes(tag[1])))
    && (!filter['#s'] || event.tags.some(tag => tag[0] === 's' && tag[1] !== undefined && filter['#s']!.includes(tag[1]))));
}

/**
 * Collects frames only. Signatures are checked later, once per distinct event
 * and in time slices: verifying inside onmessage blocked the UI thread for the
 * whole board history on every poll.
 */
/** Capture already received frames on timeout; EOSE is a query terminator, not an admission rule. */
async function fetchPage(url: string, filter: Filter, attempt?: PullTrace, relayIndex = 0,
  acceptPartial = false, bound?: number, signal?: AbortSignal | null,
  observed?: (outcome: PullOutcome, frames:number, opened:boolean, matched:number, reason?:string)=>void): Promise<{events: NostrEvent[]; eose: boolean}> {
  let matched = 0;
  let reason:string|undefined;
  let finishOutcome: PullOutcome | undefined;
  const events: NostrEvent[] = [];
  attempt?.mark('relay','begin',{relay_index:relayIndex});
  try {
    await withRelay<void>(url, (socket, finish, fail, progress) => {
      const subscriptionId = `p2pk-${Math.random().toString(36).slice(2)}`;
      socket.onmessage = (message) => {
        try {
          const frame = JSON.parse(String(message.data)) as unknown[];
          if (!Array.isArray(frame)) return;
          if (frame[0] === 'AUTH' || frame[0] === 'NOTICE') {
            const kind = frame[0];
            trace('relay', () => kind === 'AUTH' ? 'AUTH · запрос авторизации' : 'NOTICE · уведомление реле');
            return;
          }
          if (frame[0] === 'CLOSED' && frame[1] === subscriptionId) {
            reason=relayReason(frame[2]);
            fail(new Error('Реле закрыло подписку до EOSE (CLOSED).'), 'subscription_closed');
            return;
          }
          if (frame[0] === 'EVENT' && frame[1] === subscriptionId) {
            const event = frame[2] as NostrEvent;
            if (matchesFilter(event, filter)) {
              if (bound && (matched >= bound || typeof event.content !== 'string' || event.content.length > 32768)) return;
              progress(); events.push(event); matched += 1;
            }
          }
          if (frame[0] === 'EOSE' && frame[1] === subscriptionId) {
            socket.send(JSON.stringify(['CLOSE', subscriptionId]));
            finish();
          }
        } catch (error) { fail(new Error('Ошибка обработки сообщения реле.')); }
      };
      socket.send(JSON.stringify(['REQ', subscriptionId, filter]));
    }, (outcome, frames, opened) => {
      finishOutcome = outcome;
      observed?.(outcome,frames,opened,matched,reason);
      const usable = acceptPartial && ['subscription_closed','quiet_timeout','total_timeout','closed','socket_error'].includes(outcome);
      attempt?.mark('relay','end', {
        relay_index:relayIndex, frames, matched, opened:Number(opened),
        discarded: usable || outcome === 'eose' ? 0 : matched,
        partial:Number(outcome !== 'eose' && matched > 0),
      }, outcome);
    },signal);
    return {events, eose:true};
  } catch (error) {
    // Never swallow explicit cancellation or parsing/handler failures.
    if (!acceptPartial || !events.length || !finishOutcome
      || !['subscription_closed','quiet_timeout','total_timeout','closed','socket_error'].includes(finishOutcome)) throw error;
    return {events, eose:false};
  }
}

/** Legacy strict API used for non-board channels: no EOSE still rejects. */
export async function fetchOne(url: string, filter: Filter, attempt?: PullTrace, relayIndex = 0) {
  return (await fetchPage(url, filter, attempt, relayIndex)).events;
}

// A conventional NIP-01 limit is a request hint, not a server coverage promise.
export const BOARD_PAGE_LIMIT = 250;
export const BOARD_MAX_PAGES = 4;
export const BOARD_PAGE_BUDGET_MS = 60_000;
// Unverified wire copies may share a claimed id, signature and content while
// differing in a signed field. Only collapse genuinely identical wire tuples.
function wireVariant(event: NostrEvent): string {
  return JSON.stringify([event.id,event.pubkey,event.created_at,event.kind,event.tags,event.content,event.sig]);
}

type BoardRelayResult = {events:NostrEvent[]; eose:boolean; pages:number; partial:boolean;
  boundaryTies:number; capped:boolean; stalled:boolean; nextUntil?:number};

/** Descend in time instead of re-requesting a stable newest-N window forever.
 * Same-second overflow, ignored filters and relay-side truncation remain unproven.
 */
async function collectBoardRelay(url:string, base:Filter, attempt?:PullTrace, relayIndex=0,
  signal?:AbortSignal|null, resumeUntil?:number, knownIds?:ReadonlySet<string>,
  maxPages = BOARD_MAX_PAGES):Promise<BoardRelayResult> {
  const events:NostrEvent[] = [];
  const seen = new Set<string>();
  let until: number | undefined;
  let nextUntil: number | undefined;
  let eose = true, pages = 0, partial = false, boundaryTies = 0, capped = false, stalled = false;
  const started = Date.now();
  while (pages < maxPages && Date.now() - started < BOARD_PAGE_BUDGET_MS) {
    throwIfCanceled(signal);
    const requestedUntil = until;
    const filter:Filter = {...base,limit:BOARD_PAGE_LIMIT,...(until === undefined ? {} : {until})};
    let page: {events:NostrEvent[]; eose:boolean};
    try { page = await fetchPage(url, filter, attempt, relayIndex, true, undefined, signal); }
    catch (error) {
      if (!events.length) throw error;
      partial = true;
      eose = false;
      nextUntil = requestedUntil ?? resumeUntil; // retry unfinished window; preserve older hint
      break;
    }
    pages++;
    eose = eose && page.eose;
    if (!page.eose) partial = true;
    for (const event of page.events) {
      // Known IDs are discarded by verifyCollected. Never serialize their
      // full ciphertext just to deduplicate it on every idle tick.
      const variant = knownIds?.has(event.id) ? event.id : wireVariant(event);
      if (!seen.has(variant)) { events.push(event); seen.add(variant); }
    }
    if (!page.eose) {
      nextUntil = requestedUntil ?? resumeUntil; // incomplete HEAD must not erase older hint
      break;
    }
    // A one-page poll never advances an until hint. New frames still
    // undergo the same signature and scope checks in verifyCollected.
    if (maxPages === 1) break;
    // Frames are untrusted until their signatures verify. An invalid oldest
    // timestamp must not be allowed to steer the scan across valid history.
    const ordered = page.events.filter(item => Number.isSafeInteger(item.created_at) && item.created_at >= 0)
      .sort((a,b) => a.created_at-b.created_at);
    let oldest:number|undefined;
    let sliceStart=Date.now();
    for (const candidate of ordered) {
      throwIfCanceled(signal);
      if (verifyEvent(candidate)) { oldest = candidate.created_at; break; }
      if (Date.now()-sliceStart >= UI_SLICE_MS) { await yieldToUi(); sliceStart=Date.now(); }
    }
    const tie = oldest === undefined ? 0 : ordered.filter(item => item.created_at === oldest).length;
    if (page.events.length >= BOARD_PAGE_LIMIT && tie > 1) boundaryTies++;
    if (page.events.length > 0 && oldest === undefined) { stalled = true; break; }
    if (requestedUntil !== undefined && oldest !== undefined && oldest > requestedUntil) { stalled = true; break; }

    // Always visit the head once: do not starve recent work while traversing
    // historical pages across bounded attempts. The hint is NOT a watermark.
    if (pages === 1 && resumeUntil !== undefined &&
      (oldest === undefined || resumeUntil < oldest)) {
      until = resumeUntil;
      nextUntil = resumeUntil;
      continue;
    }
    if (oldest === undefined || oldest === 0) { nextUntil = undefined; break; }
    until = oldest - 1;
    nextUntil = until;
    // Unknown server cap: if all returned events are already known, probe an
    // older window even when the response had fewer than our requested limit.
    const allKnown = Boolean(knownIds && page.events.length && page.events.every(item => knownIds.has(item.id)));
    if (page.events.length < BOARD_PAGE_LIMIT && !allKnown) break;
  }
  if (pages >= maxPages && maxPages > 1 || Date.now() - started >= BOARD_PAGE_BUDGET_MS) capped = true;
  attempt?.mark('coverage','point',{relay_index:relayIndex,pages,partial:Number(partial),boundary_ties:boundaryTies,
    truncated:Number(capped),stalled:Number(stalled),wire_received:events.length,coverage_unproven:1},'partial');
  if (stalled) nextUntil = undefined;
  return {events,eose,pages,partial,boundaryTies,capped,stalled,nextUntil};
}

export interface RelayFetchOptions {
  /** Nostr ids already verified and stored: their content is fixed by the id. */
  knownIds?: ReadonlySet<string>;
  /** Unix seconds; omitted for a full pull. */
  since?: number;
  signal?: AbortSignal | null;
  attempt?: PullTrace;
  /** Optional per-relay scan hints, never a proof of coverage. */
  scanHints?: Readonly<Record<string,number>>;
  /** Head-only check for the 15 s interval; full pull performs deep traversal. */
  depth?: 'head' | 'deep';
}

/** Deduplicates across relays, skips known ids, verifies the rest without freezing the UI. */
async function verifyCollected(
  settled: PromiseSettledResult<NostrEvent[] | BoardRelayResult>[],
  options: RelayFetchOptions,
) {
  options.attempt?.mark('verify','begin');
  throwIfCanceled(options.signal);
  const candidates = new Map<string, NostrEvent[]>();
  let skipped = 0;
  for (const result of settled) {
    if (result.status !== 'fulfilled') continue;
    for (const event of Array.isArray(result.value) ? result.value : result.value.events) {
      if (options.knownIds?.has(event.id)) { skipped += 1; continue; }
      const group = candidates.get(event.id);
      if (!group) candidates.set(event.id, [event]);
      else if (!group.some(item => wireVariant(item) === wireVariant(event))) group.push(event);
    }
  }
  // A forged copy under a real id must not hide the genuine copy from another relay.
  const verified = await mapInSlices([...candidates.values()],
    group => group.find(event => verifyEvent(event)) || null, { signal: options.signal });
  const events = verified.filter((event): event is NonNullable<typeof event> => Boolean(event)) as NostrEvent[];
  options.attempt?.mark('verify','end',{known_skipped:skipped,candidate_ids:candidates.size,verified:events.length,invalid_ids:candidates.size-events.length},'ok');
  return { events, skipped };
}

export function createSignedNostrEvent(input: {
  secretKey: Uint8Array;
  kind: number;
  boardTag: string;
  content: string;
  createdAt?: number;
}) {
  return finalizeEvent({
    kind: input.kind,
    created_at: input.createdAt ?? Math.floor(Date.now() / 1000),
    tags: [
      ['d', input.boardTag],
      ['t', 'p2pkanban-roaming'],
      ['v', '1'],
    ],
    content: input.content,
  }, input.secretKey);
}

export async function publishToRelays(
  relays: string[],
  event: NostrEvent,
  minimumAcks: number,
  previous: string[] = [],
  remember?: (accepted:string[])=>Promise<void>,
) {
  // Count distinct relay endpoints, never duplicate URLs or an empty quorum.
  relays = [...new Set(relays.map(url=>url.replace(/^(wss?:\/\/[^/]+)\/$/,'$1')))];
  if (!relays.length || !Number.isInteger(minimumAcks) || minimumAcks < 1 || minimumAcks > relays.length) {
    throw new Error('Некорректный набор relay или число обязательных подтверждений.');
  }
  const settled = await Promise.allSettled(relays.map((relay) => previous.includes(relay)?Promise.resolve(relay):publishOne(relay, event)));
  const acceptedRelays = settled.flatMap((result) => result.status === 'fulfilled' ? [result.value] : []);
  const failedRelays = relays.filter((relay) => !acceptedRelays.includes(relay));
  trace('relay', () => `отправка ${event.id.slice(0, 12)}: OK ${acceptedRelays.length} из ${relays.length} настроенных, нужно ${minimumAcks}`
    + settled.flatMap((result, index) => result.status === 'rejected'
      ? [`; ${relays[index]}: ${result.reason instanceof Error ? result.reason.message : 'ошибка WebSocket'}`] : []).join(''));
  if (acceptedRelays.length < minimumAcks) {
    if (acceptedRelays.some(u=>!previous.includes(u))) await remember?.(acceptedRelays);
    throw new Error(
      `Подтверждения реле · ${acceptedRelays.length} из ${minimumAcks}. Повторим отправку.${acceptedRelays.length ? ' Правка уже может быть видна на других устройствах.' : ''}`,
    );
  }
  return { acceptedRelays, failedRelays };
}

export async function fetchFromRelays(input: {
  relays: string[];
  kind: number;
  boardTag: string;
} & RelayFetchOptions) {
  const filter: Filter = {
    kinds: [input.kind],
    '#d': [input.boardTag],
    ...(input.since ? { since: input.since } : {}),
  };
  input.attempt?.mark('fetch','begin',{relays:input.relays.length});
  const settled = await Promise.allSettled(input.relays.map((relay, i) =>
    collectBoardRelay(relay, filter, input.attempt, i, input.signal,
      input.depth === 'head' ? undefined : input.scanHints?.[relay],input.knownIds,
      input.depth === 'head' ? 1 : BOARD_MAX_PAGES)));
  throwIfCanceled(input.signal);
  const successes = settled.flatMap(item => item.status === 'fulfilled' ? [item.value] : []);
  const relayCount = successes.filter(value => value.eose).length;
  const partialCount = successes.filter(value => value.partial || !value.eose).length;
  const pages = successes.reduce((sum,value) => sum + value.pages,0);
  const boundaryTies = successes.reduce((sum,value) => sum + value.boundaryTies,0);
  const truncated = successes.filter(value => value.capped || value.stalled).length;
  input.attempt?.mark('fetch','end',{relays:input.relays.length,eose:relayCount,
    failed:settled.length-successes.length,partial:partialCount,pages,boundary_ties:boundaryTies,
    truncated,coverage_unproven:1},successes.length === input.relays.length && !partialCount && !truncated ? 'ok' : 'partial');
  trace('relay', () => `чтение доски: ответы ${successes.length}/${input.relays.length}, EOSE ${relayCount},`
    + ` partial ${partialCount}, страниц ${pages}, неизвестное покрытие`
    + settled.flatMap((result, index) => result.status === 'rejected'
      ? [`; relay#${index}: ${result.reason instanceof Error ? result.reason.message : 'WebSocket error'}`] : []).join(''));
  if (!successes.length) {
    throw new Error('Релейная связь недоступна: ни один relay не предоставил пригодный ответ.');
  }
  const { events, skipped } = await verifyCollected(settled, input);
  const scanHints:Record<string,number>={...input.scanHints};
  if (input.depth !== 'head') settled.forEach((result,index)=>{
    if (result.status !== 'fulfilled') return;
    const until = result.value.nextUntil;
    if (until === undefined) delete scanHints[input.relays[index]!];
    else scanHints[input.relays[index]!] = until;
  });
  // EOSE, even from all relays, does NOT prove that a relay did not silently truncate.
  return { events, relayCount, skipped, partialCount, pages, boundaryTies, truncated, scanHints, coverage:'unproven' as const };

}

export async function fetchDeviceCatalogEvents(input: {
  relays: string[]; kind: number; recipient: string;
} & RelayFetchOptions) {
  const filter: Filter = { kinds: [input.kind], '#p': [input.recipient] };
  const settled = await Promise.allSettled(input.relays.map(relay => fetchOne(relay, filter)));
  const relayCount = settled.filter(result => result.status === 'fulfilled').length;
  if (!relayCount) {
    const errors = settled.flatMap((r, i) => r.status === 'rejected' ? [`${input.relays[i]}: ${r.reason instanceof Error ? r.reason.message : 'ошибка WebSocket'}`] : []);
    throw new Error(`Каталог досок недоступен: ни один релей не ответил. ${errors.join('; ')}`);
  }
  const { events } = await verifyCollected(settled, input);
  return {events, relayCount};
}

/** Ring records (account-ring/1) and meeting mail (rendezvous/1): any filter, deduplicated and verified. */
export async function fetchTagged(relays: string[], filter: Filter, options: RelayFetchOptions = {}) {
  const settled = await Promise.allSettled(relays.map(relay => fetchOne(relay, filter)));
  const relayCount = settled.filter(result => result.status === 'fulfilled').length;
  const errors = settled.flatMap((r, i) => r.status === 'rejected' ? [`${relays[i]}: ${r.reason instanceof Error ? r.reason.message : 'ошибка WebSocket'}`] : []);
  trace('relay', () => `кольцо: kind ${(filter.kinds || []).join(',')}: ответили ${relayCount} из ${relays.length}${errors.length ? `; ${errors.join('; ')}` : ''}`);
  if (!relayCount) throw new Error(`Ни один relay не ответил. ${errors.join('; ')}`);
  const { events } = await verifyCollected(settled, options);
  return { events, relayCount, errors };
}

/** Publish to every relay; the caller decides what quorum means. */
export async function publishEach(relays: string[], event: NostrEvent) {
  relays = [...new Set(relays.map(url=>url.replace(/^(wss?:\/\/[^/]+)\/$/,'$1')))];
  const settled = await Promise.allSettled(relays.map(relay => publishOne(relay, event)));
  const accepted = settled.flatMap(result => result.status === 'fulfilled' ? [result.value] : []);
  const errors = settled.flatMap((r, i) => r.status === 'rejected' ? [`${relays[i]}: ${r.reason instanceof Error ? r.reason.message : 'ошибка WebSocket'}`] : []);
  trace('relay', () => `кольцо: отправка kind ${event.kind} ${event.id.slice(0, 12)}: приняли ${accepted.length} из ${relays.length}`);
  return { accepted, failed: relays.filter(relay => !accepted.includes(relay)), errors };
}

// Recovery queries are exact, individually signed reads. A disconnect after
// the last required page is safe. EOSE alone never satisfies a manifest.
export type RecoveryMark = (stage:string, counts: Record<string,number|string>)=>void;
export class RecoveryNoReply extends Error {}

export async function fetchRecoveryRecords(relays: string[], filter: Filter, signal?: AbortSignal, mark?: RecoveryMark) {
  throwIfCanceled(signal);
  const remaining = new Set(filter.ids);
  const exact = remaining.size > 0;
  const phase = exact ? 'pages' : 'heads';
  const group = new AbortController();
  const cancel = () => group.abort();
  signal?.addEventListener('abort',cancel);
  const started = Date.now();
  const found = new Map<string,NostrEvent>();
  let answered = 0;
  try {
    await Promise.all([...new Set(relays)].map(async (url,i) => {
      let page;
      try {
        page = await fetchPage(url,filter,undefined,i,true,filter.limit || 16,group.signal,
          (outcome,frames,opened,matched,reason)=>mark?.(phase,{relay:i,
            outcome:outcome==='canceled' && exact && !remaining.size && !signal?.aborted ? 'pages_complete' : outcome,
            ...(reason ? {reason} : {}),frames,opened:Number(opened),matched,ms:Date.now()-started}));
      } catch { return; }
      answered++;
      const {events} = await verifyCollected([{status:'fulfilled',value:page.events}],{signal});
      for (const event of events) {
        found.set(event.id,event);
        remaining.delete(event.id);
      }
      // Only a signed manifest fixes the entire requested set. Other relays
      // can always supply a newer head, even after the first EOSE.
      if (exact && !remaining.size) group.abort();
    }));
    throwIfCanceled(signal);
    mark?.(phase+'-result',{answered,verified:found.size,missing:remaining.size,ms:Date.now()-started});
    if (!answered) throw new RecoveryNoReply('Нет пригодного ответа реле для сверки.');
    return [...found.values()];
  } finally {
    signal?.removeEventListener('abort',cancel);
    group.abort();
  }
}
