// Local diagnostic vocabulary, not a wire protocol. No identifiers from replicated data.
import { AppState } from 'react-native';
import { isJournalDebugMode, trace } from '../errorReport/journal';
import { isSyncCanceled } from '../lib/uiBudget';

export type PullTrigger = 'open' | 'interval' | 'resume' | 'manual' | 'other' | 'r0';
export type PullPhase = 'attempt' | 'capability' | 'cache' | 'journal_read' | 'fetch' | 'relay' | 'verify' | 'decode_authority'
  | 'journal_wait' | 'journal_merge' | 'journal_persist' | 'replay' | 'cursor_persist' | 'pull_result'
  | 'local_wait' | 'recover' | 'snapshot_persist' | 'state_enqueue' | 'react_effect' | 'coverage' | 'coalesce' | 'admission' | 'dependency' | 'observed' | 'scan_hint_persist';
export type PullOutcome = 'ok' | 'error' | 'canceled' | 'skipped' | 'eose' | 'open_timeout' | 'quiet_timeout'
  | 'total_timeout' | 'socket_error' | 'subscription_closed' | 'closed' | 'handler_error' | 'partial' | 'superseded';
// Closed whitelist. Only aggregate counts, never strings or payloads.
const countNames = ['cards','queue','known','relays','eose','failed','partial','frames','matched','discarded',
  'relay_index','opened','known_skipped','candidate_ids','verified','invalid_ids','decrypt_failed','scope_failed',
  'authority_failed','accepted','fresh','journal_added','journal_events','pending','applied','tombstones','changed','snapshot',
  'cursor_before','cursor_after','since','epoch','pages','boundary_ties','truncated','stalled',
  'wire_received','coverage_unproven','coalesced','unchanged','dependency_waiting'] as const;
export type PullCounts = Partial<Record<typeof countNames[number], number>>;
const runId = Math.random().toString(36).slice(2, 12).padEnd(10, '0');
let sequence = 0;
const phases: PullPhase[] = ['attempt','capability','cache','journal_read','fetch','relay','verify','decode_authority','journal_wait',
  'journal_merge','journal_persist','replay','cursor_persist','pull_result','local_wait','recover','snapshot_persist','state_enqueue','react_effect',
  'coverage','coalesce','admission','dependency','observed','scan_hint_persist'];
const outcomes: PullOutcome[] = ['ok','error','canceled','skipped','eose','open_timeout','quiet_timeout','total_timeout',
  'socket_error','subscription_closed','closed','handler_error','partial','superseded'];
const triggers: PullTrigger[] = ['open','interval','resume','manual','other','r0'];
export class PullTrace {
  readonly id = `${runId}-${++sequence}`;
  private seq = 0;
  private readonly origin = typeof performance !== 'undefined' && typeof performance.now === 'function' ? performance.now() : null;
  private lastTick = this.origin;
  private lifecycle: 'active' | 'background' | 'unknown' =
    AppState.currentState === 'active' ? 'active' : AppState.currentState === 'background' ? 'background' : 'unknown';
  private duration = {foreground_ms:0, background_ms:0, unknown_ms:0};
  private listener: {remove():void} | undefined;
  constructor(private readonly trigger: PullTrigger, private readonly mode: 'full' | 'incremental' | 'open',
    private readonly parent?: PullTrace) {
    try {
      this.listener = AppState.addEventListener?.('change', value => {
        this.tick();
        this.lifecycle = value === 'active' ? 'active' : value === 'background' ? 'background' : 'unknown';
      });
    } catch { /* optional telemetry */ }
  }
  private tick() {
    if (this.lastTick === null || typeof performance === 'undefined') return;
    const now = performance.now();
    const elapsed = Math.max(0,now-this.lastTick);
    const target = this.lifecycle === 'active' ? 'foreground_ms' : this.lifecycle === 'background' ? 'background_ms' : 'unknown_ms';
    this.duration[target] += elapsed;
    this.lastTick = now;
  }
  mark(phase: PullPhase, edge: 'begin' | 'end' | 'point', counts: PullCounts = {}, outcome?: PullOutcome) {
    // Diagnostics must not change success/failure of the operation, including listener failures.
    try {
      if (!isJournalDebugMode() || !phases.includes(phase) || !['begin','end','point'].includes(edge)) return;
      const safe: PullCounts = {};
      for (const name of countNames) {
        const n = counts[name];
        if (typeof n === 'number' && Number.isSafeInteger(n) && n >= 0) safe[name] = n;
      }
      this.tick();
      const lifecycle = AppState.currentState;
      const revision = process.env.EXPO_PUBLIC_SOURCE_REVISION?.trim();
      const now = this.origin === null ? null : Math.max(0, Math.round(performance.now() - this.origin));
      const record = { v: 2, attempt_id: this.id, ...(this.parent ? {parent_id: this.parent.id} : {}),
        seq: ++this.seq, elapsed_ms: now, phase, edge,
        trigger: triggers.includes(this.trigger) ? this.trigger : 'other', mode: this.mode,
        lifecycle: lifecycle === 'active' || lifecycle === 'background' || lifecycle === 'inactive' ? lifecycle : 'unknown',
        foreground_ms: Math.round(this.duration.foreground_ms),
        background_ms: Math.round(this.duration.background_ms), unknown_ms: Math.round(this.duration.unknown_ms),
        ...(revision && /^[0-9a-f]{7,40}$/.test(revision) ? {build_commit: revision} : {}),
        ...(outcome && outcomes.includes(outcome) ? {outcome} : {}), counts: safe };
      trace('pull', () => JSON.stringify(record));
    } catch { /* diagnostic loss must not break sync */ }
  }
  finish(error?: unknown) {
    this.mark('attempt','end',{},error == null ? 'ok' : isSyncCanceled(error) ? 'canceled' : 'error');
    try { this.listener?.remove(); } catch { /* telemetry only */ }
  }
}
export function startPullTrace(trigger: PullTrigger, mode: 'full' | 'incremental' | 'open', parent?: PullTrace) {
  if (!isJournalDebugMode()) return undefined;
  const attempt = new PullTrace(trigger, mode, parent);
  attempt.mark('attempt','begin');
  return attempt;
}
