// Timings only. Never log frame bodies, board IDs, member keys or invitations.
export type PullOutcome = string;
export type PullTrigger = string;
export type PullTrace = ReturnType<typeof startPullTrace>;

export function startPullTrace(..._args: unknown[]) {
  const t = performance.now();
  const stats = { ms: 0, partial: 0, skipped: 0 };
  return {
    stats,
    mark(name: string, phase: string, counts: any = {}, _outcome?: string) {
      if (name === 'fetch' && phase === 'end')
        stats.partial = (counts.partial || 0) + (counts.failed || 0) + (counts.truncated || 0);
      if (counts.known_skipped) stats.skipped = counts.known_skipped;
    },
    finish(..._a: unknown[]) {
      stats.ms = Math.round(performance.now() - t);
    },
  };
}
