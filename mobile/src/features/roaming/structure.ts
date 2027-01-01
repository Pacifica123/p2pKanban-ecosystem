import type { LocalBoardSnapshot } from '../localFirst/model';
import type { ReplicaJournal } from './journal';

// This clock is local to one signed Web replica and access epoch. It cannot
// order independent authors. Keep the first lineage until the epoch changes.
export type StructureClock = {
  author: string;
  replica: string;
  revision: number;
  removed: string[];
};

export function readStructure(raw: unknown, goal: LocalBoardSnapshot, author: string, replica: string) {
  if (raw === undefined) return undefined;
  const s = raw as { version: number; revision: number; removed: string[] };
  const live = new Set(goal.columns.map((c) => c.id));
  if (
    s?.version !== 1 ||
    !Number.isSafeInteger(s.revision) ||
    s.revision < 1 ||
    !Array.isArray(s.removed) ||
    new Set(s.removed).size !== s.removed.length ||
    s.removed.some(
      (id) =>
        typeof id !== 'string' || !/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i.test(id) || live.has(id),
    ) ||
    typeof goal.board.name !== 'string' ||
    !goal.board.name.trim() ||
    goal.columns.some((c) => typeof c.name !== 'string' || !c.name.trim() || !Number.isFinite(c.position))
  ) {
    throw new Error('Некорректная версия структуры доски.');
  }
  return { author, replica, revision: s.revision, removed: s.removed };
}

export function mergeStructure(
  journal: ReplicaJournal,
  seed: LocalBoardSnapshot,
  goal: LocalBoardSnapshot,
  incoming?: StructureClock,
): ReplicaJournal {
  const prior = journal.structure;
  const same = !!incoming && prior?.author === incoming.author && prior.replica === incoming.replica;
  if (same && incoming!.revision < prior!.revision) throw new Error('Получена старая структура доски.');
  const advance = !!incoming && (!prior || (same && incoming.revision > prior.revision));
  const structure = advance ? incoming : prior;
  const byId = new Map(goal.columns.map((c) => [c.id, c]));
  const columns = seed.columns.map((c) => {
    const col = byId.get(c.id);
    byId.delete(c.id);
    return advance && col ? { ...c, name: col.name, position: col.position } : c;
  });
  const removed = new Set(structure?.removed);
  for (const c of byId.values()) if (!removed.has(c.id)) columns.push(c);
  const board = advance ? { ...seed.board, name: goal.board.name } : seed.board;
  return { ...journal, structure, seed: { ...seed, board, columns } };
}

// Reevaluate deferred deletions after every replay. A live or pending
// card keeps its column. Absence from a remote snapshot never deletes it.
export function filterRemoved<T extends { snapshot: LocalBoardSnapshot | null }>(
  result: T,
  clock?: StructureClock,
): T {
  if (!clock?.removed.length || !result.snapshot) return result;
  const snapshot = result.snapshot;
  const removed = new Set(clock.removed);
  for (const card of snapshot.cards) removed.delete(card.columnId);
  return {
    ...result,
    snapshot: { ...snapshot, columns: snapshot.columns.filter((c) => !removed.has(c.id)) },
  };
}
