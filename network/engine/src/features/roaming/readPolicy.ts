// Scheduling only. This state never authorizes or discards events. Losing it
// (restart, eviction, failed pull) forces a new deep scan.
const budgets = new Map<string, number>();
export const HEAD_LIMIT = 32;
export function beginRead(key: string, light: boolean, known: number) {
  const remaining = budgets.get(key) ?? 0;
  budgets.delete(key);
  const short = light && known > 0 && remaining > 0;
  return {
    depth: short ? ('head' as const) : ('deep' as const),
    committed(healthy: boolean) {
      if (!healthy) return;
      if (budgets.size >= 64) budgets.delete(budgets.keys().next().value!);
      budgets.set(key, short ? remaining - 1 : 3);
    },
  };
}
