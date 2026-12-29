import { init, readSessionJson as read, writeSessionJson as write, batch } from './shared/storage/storage';
import {
  loadRing,
  beginMeeting,
  saveDeviceName,
  joinerPoll,
  sayHello,
  syncRing,
} from './features/ring/service';
import {
  commitLocked,
  flushReplicaJournal,
  pullRoamingBoard,
  loadRoamingCapability,
} from './features/roaming/service';
import { loadJournal, saveJournal, projectJournal, serializeReplica } from './features/roaming/journal';
import { recoverFromWriters, recoveryDigest } from './features/roaming/recovery';
import { startPullTrace } from './shared/debug/pullTrace';
import { wireTotals } from './features/roaming/nostrRelay';
import { defaultBoardAppearance, boardThemePresets } from './features/appearance/boardTheme';
const uuid = () => crypto.randomUUID(),
  time = () => new Date().toISOString();
const need = (v: any, msg = 'Данные изменились. Закройте карточку и откройте снова.') => {
  if (!v) throw Error(msg);
};
let meeting: any,
  joining = false,
  swapping = false;
const localList = () => read<any[]>('local', []);
async function create(name: string, columns: string[], sample = false) {
  const at = time(),
    id = uuid(),
    workspaceId = uuid();
  const board = {
    id,
    name,
    workspaceId,
    isArchived: false,
    boardType: 'kanban',
    createdAt: at,
    updatedAt: at,
  };
  const cols = columns.map((name, i) => ({
    name,
    id: uuid(),
    boardId: id,
    position: 1024 * (i + 1),
    createdAt: at,
    updatedAt: at,
  }));
  const cards = sample
    ? [
        'Создать свою карточку',
        'Перенести задачу в соседнюю колонку',
        'Открыть доску без сети',
        'Установить p2pKanban',
      ].map((title, i) => ({
        id: uuid(),
        boardId: id,
        title,
        description: [
          'Нажмите + в заголовке колонки. Добавьте срок и приоритет.',
          'Откройте карточку и смените колонку или перетащите её мышью.',
          'После загрузки приложения включите авиарежим и откройте его заново.',
          'Эта доска останется только на устройстве. Для связи с ПК откройте «Кольцо».',
        ][i],
        columnId: cols[[0, 0, 1, 2][i]].id,
        position: (i + 1) * 1024,
        priority: i === 0 ? 'high' : null,
        isArchived: false,
        createdAt: at,
        updatedAt: at,
      }))
    : [];
  const checklistsByCardId: any = {};
  if (sample) {
    const c = cards[2].id,
      l = uuid();
    checklistsByCardId[c] = [
      {
        id: l,
        cardId: c,
        title: 'Проверка',
        position: 1024,
        createdAt: at,
        updatedAt: at,
        items: ['Открыть приложение', 'Добавить карточку офлайн', 'Проверить после перезапуска'].map(
          (title, i) => ({
            title,
            checklistId: l,
            id: uuid(),
            isDone: i === 0,
            completedAt: i === 0 ? at : null,
            position: (i + 1) * 1024,
            createdAt: at,
            updatedAt: at,
          }),
        ),
      },
    ];
  }
  const seed = {
    schemaVersion: 6,
    workspaceId,
    board,
    columns: cols,
    cards,
    checklistsByCardId,
    cachedAt: at,
    lastServerRefreshAt: null,
    checklistsHydratedAt: at,
    appearance: defaultBoardAppearance(id),
  };
  await batch([
    [
      'local',
      JSON.stringify([
        ...(await localList()),
        { id, name, workspaceId, local: true, space: 'На устройстве' },
      ]),
    ],
    ['roaming/journal-v2/' + id, JSON.stringify({ seed, epoch: 1, events: [], clock: 0, pending: [] })],
  ]);
  return id;
}
async function catalog() {
  const view = await loadRing(),
    local = await localList(),
    state = view.state;
  const items = view.items.filter((i) => !i.deleted),
    members = state?.members || [];
  const member = members.find((x) => x.publicKey === view.me);
  const boards = items
    .filter((i) => i.kind === 'board' && i.roaming && i.spaceId)
    .map((i) => ({
      id: i.id,
      name: i.name || 'Доска',
      space: items.find((s) => s.id === i.spaceId)?.name || 'Кольцо',
    }));
  return {
    boards: [...boards, ...local],
    ring: !state
      ? null
      : {
          name: member?.name,
          devices: members.map((m) => ({ name: m.name, role: m.role, me: m.publicKey === view.me })),
          relays: state.relays?.urls.length,
          report: view.stored?.lastSync?.quorum,
        },
  };
}
async function access(id: string) {
  const local = (await localList()).find((v) => v.id === id);
  if (local) return { ...local, boardId: id, capabilityEpoch: 1, canWrite: true };
  const cap = await loadRoamingCapability(id),
    v = await loadRing();
  need(
    v.state?.members.some((m) => m.publicKey === v.me),
    'Доступ устройства к кольцу не подтверждён.',
  );
  const item = v.items.find((i) => i.kind === 'board' && i.id === id && !i.deleted);
  need(
    cap &&
      item?.roaming &&
      item.spaceId === cap.workspaceId &&
      item.roaming.epoch === cap.capabilityEpoch &&
      item.roaming.boardKey === cap.boardKey,
    'Проверьте связку ключей и доступность минимум двух реле. Обновите кольцо.',
  );
  return { ...cap, writerPublicKeys: v.state!.members.map((m) => m.publicKey) };
}
async function view(id: string) {
  const cap = await access(id);
  const j = await loadJournal(cap, null),
    s = projectJournal(j).snapshot;
  if (s) need(s.board.id === id && s.workspaceId === cap.workspaceId, 'Неверная область доски');
  const log = j.events
    .slice(-80)
    .reverse()
    .map((e) => ({
      at: e.occurredAt,
      kind: (e.payload.activity as { kind?: string })?.kind || e.operation,
      entity: e.entityId,
      pending: j.pending.includes(e.eventId),
    }));
  return { s, log, pending: j.pending.length, count: j.events.length, local: !!cap.local };
}
const position = (a: any[]) => Math.max(0, ...a.map((x) => +x.position || 0)) + 1024;
async function edit(m: any) {
  const cap = await access(m.id);
  const journal = await loadJournal(cap, null),
    base = projectJournal(journal).snapshot;
  need(base);
  const s = structuredClone(base)!;
  let { kind, cardId, entityId, checklistId, input = {} } = m;
  if (kind === 'board.appearance.update') {
    const original = s.appearance || defaultBoardAppearance(m.id);
    need(JSON.stringify(original) === JSON.stringify(m.before));
    need(boardThemePresets.some((x) => x.id === input.themePreset));
    const optimistic = { ...original, ...input, isCustomized: true };
    const op = { id: uuid(), kind, entityId: m.id, createdAt: time(), payload: { optimistic } };
    await commitLocked(cap, op as any, s, base!);
    return m.id;
  }
  const at = time(),
    old = s.cards.find((c) => c.id === cardId);
  if (kind !== 'card.create') need(old);
  const fields = { createdAt: at, updatedAt: at };
  if (input.title !== undefined)
    need(input.title.trim() && input.title.length <= 240, 'Укажите название до 240 символов.');
  if (input.columnId)
    need(
      s.columns.some((c) => c.id === input.columnId),
      'Колонка больше не существует',
    );
  const target = input.columnId || old?.columnId;
  const next = position(s.cards.filter((c) => c.columnId === target));
  if (kind === 'card.create') {
    entityId = uuid();
    if (input.parentCardId) need(s.cards.some((c) => c.id === input.parentCardId));
    s.cards.push({ ...fields, ...input, id: entityId, boardId: m.id, position: next, isArchived: false });
  } else if (kind.startsWith('card.')) {
    entityId = cardId;
    if (m.before)
      for (const k of Object.keys(input))
        need((old![k as keyof typeof old] ?? null) === (m.before[k] ?? null));
    if (kind === 'card.delete')
      need(!s.cards.some((c) => c.parentCardId === cardId), 'Сначала удалите подзадачи.');
    if (kind === 'card.move' || (input.columnId && input.columnId !== old!.columnId)) {
      const dest = s.cards
        .filter((c) => c.id !== cardId && c.columnId === target && !c.isArchived)
        .sort((a, b) => a.position - b.position);
      const n = dest.findIndex((c) => c.id === m.beforeId);
      input.position =
        n < 0 ? next : n ? (dest[n - 1].position + dest[n].position) / 2 : dest[0].position - 1024;
    }
    if (kind === 'card.archive' || kind === 'card.unarchive')
      input = { isArchived: kind === 'card.archive', archivedAt: kind === 'card.archive' ? at : null };
    input.updatedAt = at;
    Object.assign(old!, input);
  } else {
    const lists = (s.checklistsByCardId[cardId] ??= []);
    const list = lists.find((l) => l.id === checklistId);
    if (kind === 'checklist.create') {
      entityId = uuid();
      lists.push({ ...fields, ...input, id: entityId, cardId, position: position(lists), items: [] });
    } else {
      need(list);
      if (kind === 'checklist.item.create') {
        entityId = uuid();
        list!.items.push({
          ...fields,
          ...input,
          id: entityId,
          checklistId,
          isDone: false,
          completedAt: null,
          position: position(list!.items),
        });
      } else if (kind.startsWith('checklist.item.')) {
        const item = list!.items.find((x) => x.id === entityId);
        need(item);
        if (input.isDone !== undefined) input.completedAt = input.isDone ? at : null;
        Object.assign(item!, input, { updatedAt: at });
      } else {
        entityId = checklistId;
        Object.assign(list!, input, { updatedAt: at });
      }
    }
  }
  const op = {
    id: uuid(),
    kind,
    entityId,
    createdAt: at,
    payload: { card: old, cardId, checklistId, input },
  };
  await commitLocked(cap, op as any, s, base!);
  return entityId;
}
const running = new Map();
async function exchange(m: any) {
  const cap = await access(m.id);
  need(!cap.local);
  if (m.action === 'send') {
    await flushReplicaJournal(cap);
    return;
  }
  let proof: any,
    err = '',
    result: any;
  const start = performance.now(),
    attempt = startPullTrace();
  const stopMeter = wireTotals.watch(cap.boardTag);
  try {
    if (!m.light) {
      try {
        proof = await recoverFromWriters(cap, null);
      } catch {
        /* legacy board / missing recovery */
      }
    }
    try {
      result = await pullRoamingBoard(cap, null, {
        mode: m.light ? 'incremental' : 'full',
        materialize: 'if-changed',
        attempt,
      });
    } catch (e) {
      err = String(e);
    }
    try {
      await flushReplicaJournal(cap);
    } catch {
      err = 'Есть неотправленные изменения. Повторите обмен.';
    }
    const v = await view(m.id);
    const digest = v.s && proof ? recoveryDigest(v.s) : null;
    return {
      ...stopMeter(),
      ms: Math.round(performance.now() - start),
      err,
      received: result?.received,
      relays: result?.relayCount,
      skipped: result ? attempt.stats.skipped : 0,
      partial: result ? attempt.stats.partial : 0,
      match: !!(v.s && proof && proof.targets.length && !proof.incomplete && proof.targets.every((t: string) => t === digest)),
      proof: !!proof?.targets.length,
      oldest: proof?.oldest,
    };
  } finally {
    stopMeter();
  }
}
async function run(m: any) {
  switch (m.action) {
    case 'boot':
      await init();
      if (!(await localList()).length) await create('Первая доска', ['Планы', 'В работе', 'Готово'], true);
      return catalog();
    case 'new':
      return serializeReplica(() => create(m.name, m.columns));
    case 'catalog':
      return catalog();
    case 'view':
      return view(m.id);
    case 'edit':
      need(!swapping, 'Идёт обмен ключами');
      return serializeReplica(() => edit(m));
    case 'send':
    case 'sync': {
      need(!swapping, 'Идёт обмен ключами');
      if (running.has(m.id)) return running.get(m.id).then(() => run(m));
      const p = exchange(m).finally(() => running.delete(m.id));
      running.set(m.id, p);
      return p;
    }
    case 'hello':
      need(!joining);
      await saveDeviceName(m.name);
      meeting = await beginMeeting(m.text);
      return { code: await sayHello(meeting), peer: meeting.qr.n };
    case 'poll': {
      need(meeting && !joining, 'Встреча не активна');
      need(Date.now() / 1000 < meeting.qr.x + 1, 'Срок QR истёк, покажите новый.');
      joining = true;
      try {
        const r = await joinerPoll(meeting);
        if (r.step !== 'waiting') meeting = null;
        return r.step === 'refused' ? { step: r.step, detail: r.refusal.detail } : { step: r.step };
      } finally {
        joining = false;
      }
    }
    case 'ring':
      need(!swapping && !running.size, 'Дождитесь окончания обмена доски.');
      swapping = true;
      try {
        await serializeReplica(async () => {});
        await syncRing();
        return await catalog();
      } finally {
        swapping = false;
      }
    default:
      throw Error('Неизвестная команда');
  }
}
let ready = false;
if (!navigator.locks) postMessage({ fatal: 'Для работы нужен браузер с Web Locks.' });
else
  navigator.locks.request('p2pk-device', { ifAvailable: true }, async (lock) => {
    if (!lock) {
      postMessage({
        fatal: 'Доска уже открыта. Закройте другую вкладку или приложение и обновите страницу.',
      });
      return;
    }
    self.onmessage = async ({ data: m }) => {
      try {
        need(ready || m.action === 'boot');
        const result = await run(m);
        ready = true;
        postMessage({ seq: m.seq, result });
      } catch (e) {
        postMessage({ seq: m.seq, error: e instanceof Error ? e.message : String(e) });
      }
    };
    postMessage({ ready: true });
    await new Promise(() => {});
  });
