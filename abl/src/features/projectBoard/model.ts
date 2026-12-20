// contracts/project-board/1: a read-only view of the portable board file.

export interface ProjectBoardLabel { name: string; color: string }
export interface ProjectBoardChecklist { id: string; title: string; items: { id: string; title: string; isDone: boolean }[] }
export interface ProjectBoardComment { id: string; body: string; createdAt: string }
export interface ProjectBoardCard {
  id: string;
  title: string;
  description: string;
  labels: ProjectBoardLabel[];
  checklists: ProjectBoardChecklist[];
  comments: ProjectBoardComment[];
  done: number;
  total: number;
}
export interface ProjectBoardColumn { id: string; name: string; cards: ProjectBoardCard[] }

type Row = Record<string, unknown>;

function rows(payload: Row, key: string): Row[] {
  const value = payload[key];
  return Array.isArray(value) ? value.filter((row): row is Row => Boolean(row) && typeof row === 'object') : [];
}

const text = (value: unknown) => (typeof value === 'string' ? value : '');
const position = (row: Row) => (typeof row.position === 'number' ? row.position : 0);
const byPosition = (a: Row, b: Row) => position(a) - position(b);

function groupBy<T>(rows: readonly T[], key: (row: T) => unknown) {
  const groups = new Map<unknown, T[]>();
  for (const row of rows) {
    const id = key(row);
    const group = groups.get(id);
    if (group) group.push(row);
    else groups.set(id, [row]);
  }
  return groups;
}

export function projectBoardColumns(raw: string): ProjectBoardColumn[] {
  const bundle = JSON.parse(raw) as Row;
  const payload = (bundle.payload ?? {}) as Row;
  const labels = new Map(rows(payload, 'labels').map((l) => [text(l.id), { name: text(l.name), color: text(l.color) || '#888' }]));
  const items = groupBy(rows(payload, 'checklistItems').sort(byPosition), (i) => i.checklistId);
  const checklists = rows(payload, 'checklists').sort(byPosition).map((c) => ({
    cardId: text(c.cardId),
    view: {
      id: text(c.id),
      title: text(c.title),
      items: (items.get(c.id) ?? []).map((i) => ({ id: text(i.id), title: text(i.title), isDone: i.isDone === true })),
    },
  }));
  const byCard = groupBy(checklists, (cl) => cl.cardId);
  const comments = groupBy(rows(payload, 'comments'), (m) => m.cardId);
  const cardLabels = groupBy(rows(payload, 'cardLabels'), (cl) => cl.cardId);
  const cards = rows(payload, 'cards').filter((c) => !c.archivedAt).sort(byPosition).map((c) => {
    const own = (byCard.get(c.id) ?? []).map((cl) => cl.view);
    const all = own.flatMap((cl) => cl.items);
    return {
      columnId: text(c.columnId),
      view: {
        id: text(c.id),
        title: text(c.title),
        description: text(c.description),
        labels: (cardLabels.get(c.id) ?? []).map((cl) => labels.get(text(cl.labelId))).filter((l): l is ProjectBoardLabel => Boolean(l)),
        checklists: own,
        comments: (comments.get(c.id) ?? []).map((m) => ({ id: text(m.id), body: text(m.body), createdAt: text(m.createdAt) })),
        done: all.filter((i) => i.isDone).length,
        total: all.length,
      },
    };
  });
  const byColumn = groupBy(cards, (c) => c.columnId);
  return rows(payload, 'columns').sort(byPosition).map((col) => ({
    id: text(col.id),
    name: text(col.name),
    cards: (byColumn.get(col.id) ?? []).map((c) => c.view),
  }));
}

export function projectBoardLine(board: { revision: string; lastPatchId: string; source: string }): string {
  const where = board.source === 'build' ? 'из сборки' : 'с узла';
  return `Ревизия ${board.revision} · ${board.lastPatchId} · ${where}`;
}
