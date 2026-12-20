import type { BoardBundlePreview, ImportedCardSource } from '@/features/integrations/lib/boardBundle';

export const PROJECT_BOARD_PROTOCOL = 'p2p-kanban-project-board/1';
export const PROJECT_BOARD_ID = '01a10d38-f902-7665-8612-3e74278ceafa';

export interface ProjectBoardSummary {
  protocol: typeof PROJECT_BOARD_PROTOCOL;
  boardId: string;
  revision: number;
  lastPatchId: string;
  generatedAt: string | null;
  sha256: string;
  bytes: number;
}

export interface ProjectBoardNodeSummary {
  protocol: typeof PROJECT_BOARD_PROTOCOL;
  served: { source: 'build' | 'upstream'; summary: ProjectBoardSummary };
  build: ProjectBoardSummary;
  upstream: {
    enabled: boolean;
    url: string | null;
    checkedAt: string | null;
    summary: ProjectBoardSummary | null;
    error: string | null;
  };
}

const SOURCE_LABEL = { build: 'из сборки узла', upstream: 'с GitHub (main)' } as const;

/** «Ревизия 33 · <patchId> · с GitHub (main)» and the notes under it. */
export function describeProjectBoard(summary: ProjectBoardNodeSummary): { line: string; notes: string[] } {
  const { served, build, upstream } = summary;
  const line = `Ревизия ${served.summary.revision} · ${served.summary.lastPatchId} · ${SOURCE_LABEL[served.source]}`;
  const notes: string[] = [];
  if (served.source === 'upstream' && build.revision < served.summary.revision) {
    notes.push(`В сборке узла ревизия ${build.revision}: на GitHub уже новее, узел показывает её без пересборки.`);
  }
  if (served.source === 'build' && upstream.summary && upstream.summary.revision < build.revision) {
    notes.push(`На GitHub ревизия ${upstream.summary.revision}: сборка узла новее.`);
  }
  if (!upstream.enabled) {
    notes.push('Проверка GitHub выключена на узле (P2PKANBAN_PROJECT_BOARD_UPSTREAM=off).');
  } else if (upstream.error) {
    notes.push(`GitHub не проверен: ${upstream.error}. Показана самая новая известная узлу ревизия.`);
  } else if (!upstream.checkedAt) {
    notes.push('GitHub ещё не проверялся после запуска узла.');
  }
  if (upstream.summary && upstream.summary.revision === build.revision && upstream.summary.sha256 !== build.sha256) {
    notes.push(`Две разные доски ревизии ${build.revision}: в сборке и на GitHub. Показана одна из них по правилу контракта.`);
  }
  return { line, notes };
}

export interface ProjectBoardColumnView {
  id: string;
  name: string;
  description?: string;
  cards: ImportedCardSource[];
}

/** Columns in board order, cards by position; archived cards are left out. */
export function projectBoardColumns(preview: BoardBundlePreview): ProjectBoardColumnView[] {
  const byColumn = new Map<string, ImportedCardSource[]>();
  for (const card of preview.cards) {
    if (card.isArchived) continue;
    const list = byColumn.get(card.columnId) ?? [];
    list.push(card);
    byColumn.set(card.columnId, list);
  }
  return [...preview.columns]
    .sort((a, b) => a.position - b.position)
    .map((column) => ({
      id: column.id,
      name: column.name,
      description: column.description,
      cards: (byColumn.get(column.id) ?? []).sort((a, b) => a.position - b.position),
    }));
}

function groupBy<T>(rows: readonly T[], key: (row: T) => string) {
  const groups = new Map<string, T[]>();
  for (const row of rows) {
    const id = key(row);
    const group = groups.get(id);
    if (group) group.push(row);
    else groups.set(id, [row]);
  }
  return groups;
}

/** Index the immutable query result once, preserving bundle order on ties. */
export function indexProjectBoard(preview: BoardBundlePreview) {
  const items = groupBy(preview.checklistItems, (item) => item.checklistId);
  for (const list of items.values()) list.sort((a, b) => a.position - b.position);
  const checklists = groupBy(preview.checklists, (checklist) => checklist.cardId);
  for (const list of checklists.values()) list.sort((a, b) => a.position - b.position);
  const comments = groupBy(preview.comments, (comment) => comment.cardId);
  for (const list of comments.values()) {
    list.sort((a, b) => String(a.createdAt ?? '').localeCompare(String(b.createdAt ?? '')));
  }
  return {
    ...preview,
    byCard: { checklists, comments, edges: groupBy(preview.cardLabels, (edge) => edge.cardId) },
    itemsByChecklist: items,
    orderedColumns: projectBoardColumns(preview),
  };
}

export type IndexedBoard = ReturnType<typeof indexProjectBoard>;

export function cardLabels(preview: IndexedBoard, cardId: string) {
  const ids = new Set((preview.byCard.edges.get(cardId) ?? []).map((edge) => edge.labelId));
  return preview.labels.filter((label) => ids.has(label.id));
}

export function cardChecklists(preview: IndexedBoard, cardId: string) {
  return (preview.byCard.checklists.get(cardId) ?? []).map((checklist) => ({
    ...checklist,
    items: preview.itemsByChecklist.get(checklist.id) ?? [],
  }));
}

export function cardProgress(preview: IndexedBoard, cardId: string) {
  let total = 0;
  let done = 0;
  for (const checklist of preview.byCard.checklists.get(cardId) ?? []) {
    for (const item of preview.itemsByChecklist.get(checklist.id) ?? []) {
      total++;
      if (item.isDone) done++;
    }
  }
  return total ? { done, total, percent: Math.round((done / total) * 100) } : null;
}

export function cardComments(preview: IndexedBoard, cardId: string) {
  return preview.byCard.comments.get(cardId) ?? [];
}
