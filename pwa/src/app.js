import { defaultBoardAppearance, resolveBoardPalette } from './features/appearance/boardTheme';
import jsQR from 'jsqr';
const $ = (id) => document.getElementById(id);
const esc = (s) =>
  String(s ?? '').replace(
    /[&<>"']/g,
    (x) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[x],
  );
const btn = (a, t, id = '', cls = '') =>
  '<button type="button" class="' +
  cls +
  '" data-a="' +
  a +
  '" data-id="' +
  esc(id) +
  '">' +
  esc(t) +
  '</button>';
const opt = (v, t, sel) =>
  '<option value="' + esc(v) + '" ' + (sel === v ? 'selected' : '') + '>' + esc(t) + '</option>';
const priority = { low: 'Низкий', medium: 'Средний', high: 'Высокий', urgent: 'Срочный' };
const pos = (a, b) => a.position - b.position;
const date = (s) => (s ? new Date(s).toLocaleDateString('ru', { day: 'numeric', month: 'short' }) : '');
const when = (s) =>
  new Date(s).toLocaleString('ru', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
const lower = (s) => String(s || '').toLocaleLowerCase('ru');
const project = 'project',
  dlg = $('modal'),
  lane = $('lane');
let catalog,
  id,
  v,
  s,
  seq = 0,
  worker,
  offline = false,
  camera,
  install,
  rev,
  toastTimer,
  life = 0;
let filter = {},
  drag,
  editing,
  reading = 0,
  networkError = '',
  updating = false;
const pending = new Map(),
  reports = new Map(),
  busy = new Set();
let auto = localStorage.auto === 'on';
document.documentElement.dataset.theme = localStorage.theme || 'graphite';
function toast(text) {
  clearTimeout(toastTimer);
  $('toast').hidden = false;
  $('toast').textContent = text;
  toastTimer = setTimeout(() => ($('toast').hidden = true), 4200);
}
function fail(e) {
  const msg = e?.message || String(e);
  if (dlg.open) $('error').textContent = msg;
  else if (!s && !catalog) {
    $('choose').textContent = 'Не удалось открыть';
    $('lane').innerHTML = '<div class="empty">' + esc(msg) + '<br>' + btn('reload', 'Обновить') + '</div>';
  } else toast(msg);
}
function safe(f) {
  return (...args) =>
    Promise.resolve()
      .then(() => f(...args))
      .catch(fail);
}
function call(action, data = {}) {
  return new Promise((ok, bad) => {
    pending.set(++seq, { ok, bad });
    worker.postMessage({ ...data, seq, action });
  });
}
function stopCamera() {
  camera?.getTracks().forEach((t) => t.stop());
  camera = null;
}
function close() {
  life++;
  stopCamera();
  dlg.close();
  editing = null;
}
function modal(title, body) {
  life++;
  stopCamera();
  editing = null;
  $('heading').textContent = title;
  $('body').innerHTML = body;
  $('error').textContent = '';
  if (!dlg.open) dlg.showModal();
  dlg.scrollTop = 0;
}
$('close').onclick = close;
dlg.oncancel = (e) => {
  e.preventDefault();
  close();
};
dlg.onclick = (e) => {
  if (e.target === dlg && e.clientY < dlg.getBoundingClientRect().top) close();
};
const current = () => catalog.boards.find((b) => b.id === id);
const remote = () => catalog && id !== project && current() && !current().local;
function status() {
  $('offline').textContent = !navigator.onLine ? 'Без сети' : offline ? 'Офлайн готов' : 'Загрузка кеша';
  $('sync').hidden = !remote();
  $('sync').disabled = busy.has(id);
  $('sync').textContent = busy.has(id) ? 'Обмен…' : 'Обмен';
  $('state').textContent =
    id === project
      ? 'Только чтение · r' + rev.boardRevision
      : !remote()
        ? 'На устройстве · ' + (s?.cards.length || 0) + ' карт.'
        : (v?.pending ? 'Очередь ' + v.pending + ' · ' : '') +
          (busy.has(id) ? 'Обмен с реле' : reports.get(id)?.label || 'Доска кольца');
}
function jump(i) {
  const col = lane.children[i];
  if (!col) return;
  lane.scrollTo({ left: col.offsetLeft - lane.children[0].offsetLeft, behavior: 'smooth' });
}
function tabs() {
  const index = Math.max(0, Math.round(lane.scrollLeft / ((lane.children[0]?.offsetWidth || 1) + 10)));
  [...$('tabs').children].forEach((el, i) => {
    el.classList.toggle('current', i === index);
    if (i === index && el.offsetWidth) $('tabs').scrollLeft = el.offsetLeft - $('tabs').offsetLeft - 24;
  });
}
lane.onscroll = tabs;
function palette() {
  const area = document.querySelector('main');
  area.removeAttribute('style');
  const a = s?.appearance;
  const mode = !localStorage.theme || localStorage.theme === 'graphite' ? 'dark' : 'light';
  if (a?.wallpaper && ['midnight-blue', 'forest-mint', 'plum-ink', 'sunrise-coral'].includes(a.themePreset)) {
    const p = resolveBoardPalette(a, mode);
    for (const [css, k] of Object.entries({
      bg: 'background',
      rail: 'column',
      card: 'card',
      fg: 'text',
      muted: 'muted',
      line: 'border',
      accent: 'accent',
    }))
      if (/^#[a-f0-9]{6}$/i.test(p[k])) area.style.setProperty('--' + css, p[k]);
  }
}
function render(reset = false) {
  palette();
  status();
  $('choose').textContent = current()?.name || s?.board.name || 'Мои доски';
  $('tools').hidden = !s;
  $('add').hidden = id === project;
  $('tabs').innerHTML = '';
  if (!s) {
    lane.innerHTML =
      '<div class="empty"><h2>Пока нет локальной копии</h2><p>' +
      esc(
        networkError ||
          'Дождитесь загрузки. Если доска ещё не опубликована, откройте её на Web и запустите обмен.',
      ) +
      '</p>' +
      btn('details', 'Подробности') +
      '</div>';
    return;
  }
  const offsets = [...lane.querySelectorAll('.stack')].map((e) => e.scrollTop),
    x = lane.scrollLeft;
  const needle = lower($('search').value.trim());
  const colors = ['#8db6ff', '#f2bf75', '#81d6b1', '#c4a4fd', '#ef929e'];
  const filtered = filter.archive || filter.priority || filter.overdue;
  $('filter').textContent = filtered ? 'Сбросить' : 'Фильтры';
  const byID = new Map(s.cards.map((c) => [c.id, c]));
  const list = s.cards
    .filter((c) => {
      if (
        !!c.isArchived !== !!filter.archive ||
        (filter.priority && c.priority !== filter.priority) ||
        (filter.overdue && !(Date.parse(c.dueAt) < Date.now()))
      )
        return false;
      return (
        !needle ||
        [
          c.title,
          c.description,
          ...(s.checklistsByCardId[c.id] || []).flatMap((l) => [l.title, ...l.items.map((i) => i.title)]),
        ].some((t) => lower(t).includes(needle))
      );
    })
    .sort(pos);
  lane.innerHTML = [...s.columns]
    .sort(pos)
    .map((col, i) => {
      const cards = list.filter((c) => c.columnId === col.id);
      $('tabs').insertAdjacentHTML('beforeend', btn('jump', col.name + ' · ' + cards.length, i));
      return (
        '<section data-col="' +
        esc(col.id) +
        '" style="--dot:' +
        colors[i % 5] +
        '"><div class="line colhead"><span class="grow">' +
        esc(col.name) +
        '</span><small>' +
        cards.length +
        '</small>' +
        (id === project ? '' : btn('create', '＋', col.id)) +
        '</div><div class="stack">' +
        (cards
          .map((c) => {
            const items = (s.checklistsByCardId[c.id] || []).flatMap((l) => l.items),
              done = items.filter((t) => t.isDone).length;
            const badges = [
              c.priority
                ? '<span class="badge ' +
                  (['high', 'urgent'].includes(c.priority) ? 'urgent' : '') +
                  '">' +
                  esc(priority[c.priority]) +
                  '</span>'
                : '',
              s.appearance?.showCardDates !== false && c.dueAt
                ? '<span class="badge ' +
                  (Date.parse(c.dueAt) < Date.now() ? 'urgent' : '') +
                  '">' +
                  date(c.dueAt) +
                  '</span>'
                : '',
              items.length ? '<span class="badge">✓ ' + done + ' / ' + items.length + '</span>' : '',
            ].join('');
            return (
              '<button class="tile" data-a="edit" draggable="' +
              (id !== project) +
              '" data-id="' +
              esc(c.id) +
              '">' +
              (c.parentCardId ? '<small>' + esc(byID.get(c.parentCardId)?.title) + '</small><br>' : '') +
              esc(c.title) +
              (s.appearance?.showCardDescription !== false && c.description
                ? '<p>' + esc(c.description) + '</p>'
                : '') +
              (badges ? '<div class="chips">' + badges + '</div>' : '') +
              (s.appearance?.showChecklistProgress !== false && items.length
                ? '<progress max="' + items.length + '" value="' + done + '"></progress>'
                : '') +
              '</button>'
            );
          })
          .join('') ||
          '<div class="empty">' + (filtered || needle ? 'Нет совпадений' : 'Нет карточек') + '</div>') +
        '</div></section>'
      );
    })
    .join('');
  lane.scrollLeft = reset ? 0 : x;
  if (!reset) lane.querySelectorAll('.stack').forEach((e, i) => (e.scrollTop = offsets[i] || 0));
  tabs();
}
$('search').oninput = () => render();
async function refresh(reset = false) {
  const token = ++reading;
  let result;
  if (id === project) {
    const p = (await (await fetch('./project-board.json')).json()).payload;
    const groups = {};
    for (const l of p.checklists)
      (groups[l.cardId] ??= []).push({ ...l, items: p.checklistItems.filter((i) => i.checklistId === l.id) });
    result = {
      s: {
        board: p.boards[0],
        columns: p.columns,
        cards: p.cards,
        checklistsByCardId: groups,
        comments: p.comments,
      },
    };
  } else result = await call('view', { id });
  if (token !== reading) return;
  v = result;
  s = v.s;
  render(reset);
}
async function openBoard(key) {
  close();
  id = key;
  localStorage.board = key;
  filter = {};
  $('search').value = '';
  s = v = null;
  networkError = '';
  render(true);
  try {
    await refresh(true);
  } catch (e) {
    if (id === key) {
      networkError = e.message;
      render();
    }
    return;
  }
  if (id === key && remote() && navigator.onLine && (!s || auto || v.pending))
    sync(!s || !auto ? 'sync' : 'light');
}
async function sync(mode = 'sync') {
  const key = id;
  if (!remote() || busy.has(key) || updating || !navigator.onLine) return;
  const started = Date.now();
  busy.add(key);
  status();
  try {
    const r = await call(mode === 'send' ? 'send' : 'sync', { id: key, light: mode === 'light' });
    if (r) {
      const label = r.err
        ? 'Обмен неполный'
        : r.partial
          ? 'Частичный ответ'
          : r.match
            ? 'Сверено с автором'
            : 'Реле с EOSE ' + (r.relays ?? '—');
      reports.set(key, { ...r, label, at: Date.now() });
    } else reports.set(key, { label: 'Отправлено на реле', at: Date.now() });
  } catch (e) {
    reports.set(key, { label: 'Проверить обмен', err: e.message, at: Date.now() });
  } finally {
    const completed = reports.get(key);
    if (completed) {
      completed.mode = mode;
      completed.elapsed = Date.now() - started;
    }
    busy.delete(key);
    if (id === key) {
      networkError = reports.get(key)?.err || '';
      try {
        await refresh();
      } catch (e) {
        fail(e);
      }
      status();
    }
  }
}
$('sync').onclick = () => (catalog && navigator.onLine ? sync() : toast('Сейчас нет сети'));
addEventListener('offline', () => catalog && status());
addEventListener('online', () => {
  if (catalog) {
    status();
    if (auto || v?.pending) sync();
  }
});
setInterval(() => {
  if (catalog && !document.hidden && !dlg.open && navigator.onLine && (auto || v?.pending))
    sync(auto ? 'light' : 'send');
}, 60000);
function details() {
  const r = reports.get(id);
  modal(
    'Обмен и история',
    '<p>' +
      (id === project
        ? esc(rev.lastPatchId)
        : v?.local
          ? 'Локальная доска. Изменения не покидают этот браузер.'
          : 'В очереди ' +
            (v?.pending ?? '—') +
            '. Подтверждение реле не гарантирует, что другой клиент уже применил запись.') +
      '</p>' +
      (r
        ? '<h3>' +
          esc(r.label) +
          ' · ' +
          when(r.at) +
          '</h3><p>' +
          (r.mode === 'send' ? 'Отправка' : r.mode === 'light' ? 'Краткая сверка' : 'Полная сверка') +
          ' · ' + r.elapsed + ' мс</p><p>' +
          esc(r.err) +
          (r.ms
            ? ' ' +
              r.ms +
              ' мс · ' +
              (r.bytes / 1000).toFixed(1) +
              ' КБ входящего текста WebSocket · новых событий канала ' +
              (r.received ?? '—') +
              ' · реле с EOSE ' + (r.relays ?? '—') +
              (r.auth ? ' · запросов авторизации (AUTH) ' + r.auth : '') +
              (r.notices ? ' · уведомлений (NOTICE) ' + r.notices : '') +
              (r.closed ? ' · закрытий подписки до EOSE (CLOSED) ' + r.closed : '') +
              ' · известных пропущено ' +
              r.skipped +
              ' · ' +
              (r.match
                ? 'Совпали название доски, колонки, поля карточек и чек-листы. Комментарии, метки и оформление не сверялись. ' + (r.oldest ? 'Самая ранняя отметка автора ' + when(r.oldest*1000) : 'Дата копии неизвестна') + '. Актуальность не гарантирована.'
                : r.proof
                  ? 'Есть расхождение или неполный ответ авторов.'
                  : 'Сверки с автором нет.')
            : '') +
          '</p>'
        : '') +
      (remote() ? btn('full', 'Повторить полный обмен', '', 'primary') : '') +
      (v?.log
        ? '<h3>Журнал · ' +
          v.count +
          '</h3>' +
          v.log
            .map(
              (e) =>
                '<p>' +
                when(e.at) +
                ' · ' +
                esc(e.kind) +
                (e.pending ? ' · в очереди' : '') +
                '<br>' +
                esc(s?.cards.find((c) => c.id === e.entity)?.title) +
                '</p>',
            )
            .join('')
        : ''),
  );
}
$('state').onclick = () => catalog && details();
function boards() {
  if (!catalog) return;
  modal(
    'Мои доски',
    catalog.boards
      .map(
        (b) =>
          '<button class="row" data-a="open" data-id="' +
          esc(b.id) +
          '">' +
          esc(b.name) +
          '<small>' +
          esc(b.space) +
          (b.local ? '' : ' · кольцо') +
          '</small></button>',
      )
      .join('') +
      '<div class="actions">' +
      btn('new', 'Создать локальную', '', 'primary') +
      btn('ring', 'Кольцо устройств') +
      '</div><h3>Проект</h3>' +
      btn('open', 'Экосистема p2pKanban · r' + rev.boardRevision, project, 'row'),
  );
}
$('home').onclick = $('choose').onclick = boards;
function appearance() {
  const a = s.appearance || defaultBoardAppearance(id);
  const names = {
    system: 'Как в приложении',
    'forest-mint': 'Мята',
    'plum-ink': 'Слива',
    'midnight-blue': 'Полночь',
    'sunrise-coral': 'Коралл',
  };
  modal(
    'Оформление доски',
    '<p>' +
      (remote() ? 'Изменение отправится другим участникам доски.' : 'Только на этом устройстве.') +
      '</p><label>Палитра<select id="preset">' +
      Object.entries(names)
        .map(([k, t]) => opt(k, t, a.themePreset))
        .join('') +
      '</select></label>' +
      Object.entries({
        showCardDescription: 'Описание',
        showCardDates: 'Даты',
        showChecklistProgress: 'Прогресс чек-листов',
      })
        .map(
          ([k, t]) =>
            '<label class="line"><input type="checkbox" id="' +
            k +
            '" ' +
            (a[k] === false ? '' : 'checked') +
            '>' +
            t +
            '</label>',
        )
        .join('') +
      '<button id="styleSave" class="primary">Сохранить</button>',
  );
  $('styleSave').onclick = safe(() =>
    save('board.appearance.update', {
      before: a,
      input: {
        themePreset: $('preset').value,
        showCardDescription: $('showCardDescription').checked,
        showCardDates: $('showCardDates').checked,
        showChecklistProgress: $('showChecklistProgress').checked,
      },
    }),
  );
}
function prefs() {
  if (!rev) return;
  modal(
    'Настройки',
    '<label>Тема<select id="theme">' +
      Object.entries({ graphite: 'Графит', azure: 'Лазурь', lemon: 'Лимон', silver: 'Серебро' })
        .map(([k, t]) => opt(k, t, localStorage.theme))
        .join('') +
      '</select></label>' +
      (s && id !== project ? btn('appearance', 'Оформление доски', '', 'row') : '') +
      '<label class="line"><input type="checkbox" id="auto"  ' +
      (auto ? 'checked' : '') +
      '>Автообмен открытой доски</label><p>Раз в минуту при активном окне. Может расходовать мобильный трафик. Новые правки отправляются сразу при наличии сети.</p>' +
      '<h3>Установка</h3>' +
      (install
        ? btn('install', 'Установить', '', 'primary')
        : '<p>В Chrome откройте меню → «Добавить на главный экран» → «Установить». В режиме приложения этот шаг уже выполнен.</p>') +
      '<p id="retention"></p>' +
      btn('persist', 'Запросить постоянное хранение') +
      '<p>Очистка данных сайта удалит ключ устройства, локальные доски и неотправленные правки. Сохраняйте тот же браузер, адрес и порт.</p><small>PWA 0.1.0 · ' +
      esc(rev.lastPatchId) +
      '</small>',
  );
  $('theme').onchange = (e) => {
    document.documentElement.dataset.theme = localStorage.theme = e.target.value;
    palette();
  };
  $('auto').onchange = (e) => {
    auto = e.target.checked;
    localStorage.auto = auto ? 'on' : 'off';
  };
  retention();
}
async function retention() {
  const persisted = await navigator.storage?.persisted?.();
  if ($('retention'))
    $('retention').textContent = persisted
      ? 'Браузер выделил постоянное хранилище.'
      : 'Хранилище может быть очищено при нехватке места.';
}
$('prefs').onclick = prefs;
addEventListener('beforeinstallprompt', (e) => {
  e.preventDefault();
  install = e;
});
function filterMenu() {
  if (filter.archive || filter.priority || filter.overdue) {
    filter = {};
    render();
    return;
  }
  modal(
    'Фильтры',
    '<label>Приоритет<select id="pri"><option value="">Любой</option>' +
      Object.entries(priority)
        .map(([k, t]) => opt(k, t))
        .join('') +
      '</select></label><label class="line"><input type="checkbox" id="late">Только просроченные</label><label class="line"><input type="checkbox" id="arch">Архив</label>' +
      btn('apply', 'Показать', '', 'primary'),
  );
}
$('filter').onclick = filterMenu;
const localDate = (t) =>
  t ? new Date(Date.parse(t) - new Date(t).getTimezoneOffset() * 60000).toISOString().slice(0, 16) : '';
const lookup = (k) => s.cards.find((c) => c.id === k);
let saving = false;
async function save(kind, args, after = close) {
  if (saving || id === project) return;
  saving = true;
  const key = id,
    token = life;
  try {
    const entity = await call('edit', { ...args, id: key, kind });
    if (key !== id) return;
    await refresh();
    reports.delete(key);
    status();
    if (life === token) after(entity);
    if (remote() && navigator.onLine) {
      if (busy.has(key))
        call('send', { id: key })
          .then(() => {
            if (id === key) return refresh();
          })
          .catch(fail);
      else sync('send');
    }
  } finally {
    saving = false;
  }
}
function projectRow(i) {
  const [first, ...notes] = i.title.split('\n');
  const label = esc(first.replace(/^\[[a-z0-9+-]+\] (?=\[)/, ''));
  return '<div class="project-row"><input type="checkbox" disabled aria-label="' + label + '" ' +
    (i.isDone ? 'checked' : '') + '>' + (notes.length ?
      '<details><summary>' + label + '</summary><small class="pre">' + esc(notes.join('\n')) + '</small></details>'
      : '<span>' + label + '</span>') + '</div>';
}
function checkRows(c, readonly) {
  return (s.checklistsByCardId[c.id] || [])
    .sort(pos)
    .map(
      (l) =>
        '<div class="line"><h3 class="grow">' +
        esc(l.title) +
        '</h3>' +
        (readonly ? '' : btn('renameList', 'Изм.', l.id, 'flat') + btn('delList', '×', l.id, 'flat danger')) +
        '</div>' +
        [...l.items]
          .sort(pos)
          .map(
            (i) => readonly ? projectRow(i) :
              '<div class="check" data-list="' +
              esc(l.id) +
              '"><input type="checkbox" aria-label="' +
              esc(i.title) +
              '" data-item="' +
              esc(i.id) +
              '" ' +
              (i.isDone ? 'checked' : '') +
              (readonly ? ' disabled' : '') +
              '>' +
              btn(readonly ? 'none' : 'renameItem', i.title, i.id, 'flat ' + (i.isDone ? 'done' : '')) +
              (readonly ? '' : btn('delItem', '×', i.id, 'flat danger')) +
              '</div>',
          )
          .join('') +
        (readonly ? '' : btn('item', '+ Пункт', l.id, 'flat')),
    )
    .join('');
}
function editor(k, col, parent) {
  const c = k ? lookup(k) : { columnId: col || s.columns[0].id, parentCardId: parent };
  if (!c) throw Error('Карточка больше не существует');
  const children = s.cards.filter((x) => x.parentCardId === k && k);
  if (id === project) {
    modal(
      c.title,
      '<p class="pre">' +
        esc(c.description) +
        '</p>' +
        checkRows(c, true) +
        (s.comments || [])
          .filter((x) => x.cardId === k)
          .map((x) => '<h3>' + when(x.createdAt) + '</h3><p class="pre">' + esc(x.body) + '</p>')
          .join(''),
    );
    return;
  }
  modal(
    k ? 'Карточка' : parent ? 'Подзадача' : 'Новая карточка',
    (c.parentCardId ? '<small>' + esc(lookup(c.parentCardId)?.title) + '</small>' : '') +
      '<form id="card"><label>Название<input id="title" maxlength="240" required value="' +
      esc(c.title) +
      '"></label>' +
      '<label>Описание<textarea id="description" maxlength="20000">' +
      esc(c.description) +
      '</textarea></label>' +
      '<div class="line"><label>Колонка<select id="column">' +
      [...s.columns]
        .sort(pos)
        .map((x) => opt(x.id, x.name, c.columnId))
        .join('') +
      '</select></label>' +
      '<label>Приоритет<select id="priority"><option value="">Нет</option>' +
      Object.entries(priority)
        .map(([v, t]) => opt(v, t, c.priority))
        .join('') +
      '</select></label></div>' +
      '<label>Начало<input type="datetime-local" id="start" value="' +
      localDate(c.startAt) +
      '"></label><label>Срок<input type="datetime-local" id="due" value="' +
      localDate(c.dueAt) +
      '"></label>' +
      '<button class="primary" type="submit">Сохранить</button></form>' +
      (k
        ? '<div id="checks">' +
          checkRows(c, false) +
          '</div><div class="actions">' +
          btn('list', '+ Чек-лист') +
          btn('child', '+ Подзадача') +
          '</div>' +
          children.map((t) => btn('edit', t.title, t.id, 'row')).join('') +
          '<div class="actions">' +
          btn('archive', c.isArchived ? 'Восстановить' : 'В архив') +
          btn('delete', 'Удалить', '', 'danger') +
          '</div>'
        : ''),
  );
  editing = c;
  $('card').onsubmit = safe(async (e) => {
    e.preventDefault();
    const dt = (el, original) =>
      $(el).value === localDate(original)
        ? original || null
        : $(el).value
          ? new Date($(el).value).toISOString()
          : null;
    const input = {
      title: $('title').value.trim(),
      description: $('description').value || null,
      columnId: $('column').value,
      priority: $('priority').value || null,
      startAt: dt('start', c.startAt),
      dueAt: dt('due', c.dueAt),
    };
    if (input.startAt && input.dueAt && input.startAt > input.dueAt) throw Error('Срок раньше начала');
    if (k) {
      if (!input.description && !c.description) delete input.description;
      for (const field of Object.keys(input)) if ((c[field] ?? null) === input[field]) delete input[field];
      if (!Object.keys(input).length) {
        close();
        return;
      }
    } else input.parentCardId = parent || null;
    const move = k && input.columnId && Object.keys(input).length === 1;
    await save(
      !k ? 'card.create' : move ? 'card.move' : 'card.update',
      { cardId: k, before: c, input },
      () => {
        close();
        if (input.columnId) jump([...s.columns].sort(pos).findIndex((x) => x.id === input.columnId));
      },
    );
  });
  if (!k) $('title').focus();
}
function updateChecks() {
  if (!editing || !$('checks')) return;
  const c = lookup(editing.id);
  if (!c) {
    close();
    return;
  }
  $('checks').innerHTML = checkRows(c, false);
}
$('add').onclick = () =>
  s &&
  editor(
    null,
    lane.querySelectorAll('section')[
      [...$('tabs').children].findIndex((x) => x.classList.contains('current'))
    ]?.dataset.col,
  );
lane.ondragstart = (e) => {
  drag = e.target.closest('.tile')?.dataset.id;
  if (drag) e.dataTransfer.setData('text/plain', drag);
};
lane.ondragover = (e) => {
  if (drag) e.preventDefault();
};
lane.ondragend = () => (drag = null);
lane.ondrop = safe(async (e) => {
  if (!drag) return;
  e.preventDefault();
  const col = e.target.closest('section')?.dataset.col,
    beforeId = e.target.closest('.tile')?.dataset.id;
  if (col && drag !== beforeId)
    await save('card.move', { cardId: drag, beforeId, input: { columnId: col } }, () => {});
});
$('body').onchange = safe(async (e) => {
  const entityId = e.target.dataset.item;
  if (!entityId) return;
  e.target.disabled = true;
  try {
    await save(
      'checklist.item.update',
      {
        cardId: editing.id,
        entityId,
        checklistId: e.target.closest('[data-list]').dataset.list,
        input: { isDone: e.target.checked },
      },
      updateChecks,
    );
  } finally {
    updateChecks();
  }
});
function ring() {
  if (!catalog) return;
  const r = catalog.ring;
  if (r) {
    modal(
      'Кольцо устройств',
      '<p>Для общего доступа создайте доску в Web. Локальные доски остаются только в этом браузере.</p><p>Реле в кольце · ' +
        r.relays +
        '</p>' +
        r.devices
          .map(
            (m) =>
              '<div class="row">' +
              esc(m.name) +
              (m.me ? ' · это устройство' : '') +
              '<br><small>' +
              (m.role === 'admin' ? 'Администратор' : 'Участник') +
              '</small></div>',
          )
          .join('') +
        '<div class="actions">' +
        btn('exchange', 'Обновить кольцо', '', 'primary') +
        btn('boards', 'Доски') +
        '</div><p>Обновляет участников и ключи. Для загрузки содержимого откройте нужную доску.</p>' +
        (r.report === false ? '<p>Не все публикации получили достаточно подтверждений.</p>' : ''),
    );
    return;
  }
  modal(
    'Подключить устройство',
    '<p>Локальные доски остаются в браузере. Подключение устройства не переносит их в кольцо и не создаёт резервную копию.</p><p>На своём Web-узле откройте «Кольцо устройств» и выберите «Показать QR: телефон входит в кольцо узла».</p><p>Браузер получит ключи всех досок кольца. Проверяйте код на обоих экранах.</p>' +
      '<label>Имя устройства<input id="device" maxlength="64" value="PWA · браузер"></label><video id="video" playsinline muted hidden></video><div class="actions">' +
      btn('scan', 'Сканировать QR', '', 'primary') +
      btn('image', 'Фото QR') +
      '</div><input hidden id="image" type="file" accept="image/*">' +
      '<details><summary>Вставить текст QR</summary><textarea id="invite" spellcheck="false" autocomplete="off"></textarea>' +
      btn('join', 'Продолжить') +
      '</details>',
  );
  $('image').onchange = safe(async (e) => {
    const f = e.target.files[0];
    if (!f) return;
    const img = await createImageBitmap(f),
      qr = scan(img, img.width, img.height);
    img.close();
    if (!qr) throw Error('QR не распознан. Выберите более чёткий снимок.');
    await join(qr);
  });
}
$('ring').onclick = ring;
function scan(img, w, h) {
  const scale = Math.min(1, 1400 / Math.max(w, h)),
    canvas = document.createElement('canvas');
  canvas.width = w * scale;
  canvas.height = h * scale;
  const ctx = canvas.getContext('2d');
  ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
  const a = ctx.getImageData(0, 0, canvas.width, canvas.height);
  return jsQR(a.data, a.width, a.height)?.data;
}
async function cameraOn() {
  const token = life;
  stopCamera();
  const stream = await navigator.mediaDevices.getUserMedia({
    video: { facingMode: { ideal: 'environment' }, width: { ideal: 1280 } },
    audio: false,
  });
  if (life !== token) {
    stream.getTracks().forEach((t) => t.stop());
    return;
  }
  camera = stream;
  const video = $('video');
  video.hidden = false;
  video.srcObject = stream;
  await video.play();
  const poll = safe(async () => {
    if (camera !== stream || life !== token) return;
    const text = video.videoWidth && scan(video, video.videoWidth, video.videoHeight);
    if (text) {
      stopCamera();
      video.hidden = true;
      return join(text);
    }
    setTimeout(poll, 260);
  });
  poll();
}
async function join(text) {
  const name = $('device').value;
  modal('Встреча', '<p>Отправляем подписанный запрос через реле…</p>');
  const token = life;
  let hello;
  try {
    hello = await call('hello', { text, name });
  } catch (e) {
    if (token === life) ring();
    throw e;
  }
  if (token !== life) return;
  $('body').innerHTML =
    '<p>Узел · ' +
    esc(hello.peer) +
    '</p><div class="code">' +
    esc(hello.code) +
    '</div><p>Сверьте этот код с Web. При совпадении подтвердите вход на ПК. Рекомендуем роль «Только участник».</p><p id="poll">Ждём подтверждения…</p>';
  const poll = safe(async () => {
    if (token !== life) return;
    let r;
    try {
      r = await call('poll');
    } catch (e) {
      catalog = await call('catalog');
      if (catalog.ring && token === life) ring();
      throw e;
    }
    if (r.step === 'waiting') {
      if (token === life) setTimeout(poll, 1800);
      return;
    }
    if (r.step === 'refused') throw Error(r.detail || 'Узел отклонил запрос');
    catalog = await call('catalog');
    if (token === life) boards();
  });
  poll();
}
document.addEventListener(
  'click',
  safe(async (e) => {
    const b = e.target.closest('[data-a]');
    if (!b || b.disabled) return;
    $('error').textContent = '';
    const a = b.dataset.a,
      k = b.dataset.id,
      c = editing;
    switch (a) {
      case 'reload':
        return location.reload();
      case 'appearance':
        return appearance();
      case 'open':
        return openBoard(k);
      case 'boards':
        return boards();
      case 'jump':
        return jump(+k);
      case 'details':
        return details();
      case 'filter':
        return filterMenu();
      case 'apply':
        filter = { priority: $('pri').value, archive: $('arch').checked, overdue: $('late').checked };
        close();
        return render();
      case 'full':
        close();
        return sync();
      case 'new':
        return modal(
          'Локальная доска',
          '<p>Эта доска останется в текущем профиле браузера. Очистка данных сайта удалит её. Перенести доску в кольцо пока нельзя. Для работы на нескольких устройствах создайте общую доску в Web и обновите кольцо.</p><label>Название<input id="name" maxlength="100"></label><label>Колонки через запятую<input id="cols" value="Планы, В работе, Готово" maxlength="500"></label>' +
            btn('make', 'Создать', '', 'primary'),
        );
      case 'make': {
        const name = $('name').value.trim(),
          columns = $('cols')
            .value.split(',')
            .map((x) => x.trim())
            .filter(Boolean);
        if (!name || !columns.length || columns.length > 20) throw Error('Укажите название и 1–20 колонок');
        b.disabled = true;
        const key = await call('new', { name, columns });
        catalog = await call('catalog');
        return openBoard(key);
      }
      case 'install':
        if (install) {
          await install.prompt();
          install = null;
          close();
        }
        return;
      case 'persist':
        await navigator.storage.persist();
        return retention();
      case 'ring':
        return ring();
      case 'exchange':
        b.disabled = true;
        updating = true;
        b.textContent = 'Обмен…';
        try {
          catalog = await call('ring');
          if (dlg.open) ring();
          if (!current() && id !== project) return openBoard(catalog.boards[0].id);
          await refresh();
        } finally {
          updating = false;
          b.disabled = false;
          b.textContent = 'Обновить кольцо';
        }
        return;
      case 'scan':
        return cameraOn();
      case 'image':
        return $('image').click();
      case 'join':
        return join($('invite').value);
      case 'edit':
        return editor(k);
      case 'create':
        return editor(null, k);
      case 'child':
        return editor(null, c.columnId, c.id);
      case 'archive':
        return save(c.isArchived ? 'card.unarchive' : 'card.archive', { cardId: c.id });
      case 'delete':
        if (confirm('Удалить карточку «' + c.title + '»? Действие необратимо.'))
          return save('card.delete', { cardId: c.id });
        return;
      case 'list':
      case 'item':
      case 'renameList':
      case 'renameItem':
      case 'delList':
      case 'delItem': {
        const item = a === 'item' || a.endsWith('Item'),
          del = a.startsWith('del'),
          rename = a.startsWith('rename');
        const checklistId = b.closest('[data-list]')?.dataset.list || k;
        const list = s.checklistsByCardId[c.id]?.find((l) => l.id === checklistId);
        const old = item ? list?.items.find((i) => i.id === k) : list;
        const commit = title => save(
          'checklist.' + (item ? 'item.' : '') + (del ? 'delete' : rename ? 'update' : 'create'),
          { cardId: c.id, entityId: k, checklistId, input: del ? {} : { title } },
          updateChecks,
        );
        if (del) {
          if (confirm('Удалить «' + old.title + '»?')) return commit();
          return;
        }
        $('checkForm')?.remove();
        const form = document.createElement('form');
        form.id = 'checkForm';
        form.innerHTML = '<label>' + (item ? 'Название пункта' : 'Название списка') +
          '<input required maxlength="240"></label><div class="actions"><button type="submit" class="primary">Сохранить</button>' +
          '<button type="button">Отмена</button></div>';
        b.closest('.actions, .row, button').after(form);
        const input = form.querySelector('input');
        input.value = rename ? old.title : '';
        const cancel = () => { form.remove(); b.focus(); };
        form.querySelector('[type=button]').onclick = cancel;
        form.onkeydown = event => {
          if (event.key === 'Escape') { event.preventDefault(); cancel(); }
        };
        form.onsubmit = safe(async event => {
          event.preventDefault();
          const title = input.value.trim();
          if (!title || !form.isConnected || editing !== c) return;
          const submit = form.querySelector('[type=submit]');
          if (submit.disabled) return;
          submit.disabled = true;
          try { await commit(title); form.remove(); }
          finally { submit.disabled = false; }
        });
        input.focus();
        input.select();
        return;
      }
    }
  }),
);
async function boot() {
  if (!isSecureContext || !navigator.serviceWorker)
    throw Error('Нужен HTTPS или http://localhost. Откройте через start.py.');
  const projectData = await (await fetch('./project-board.json')).json();
  rev = projectData.origin;
  navigator.serviceWorker
    .register('./sw.js', { updateViaCache: 'none' })
    .then(() => navigator.serviceWorker.ready)
    .then(() => {
      offline = true;
      if (catalog) status();
    })
    .catch(() => toast('Кеш не готов. Проверьте доступ к серверу.'));
  worker = new Worker('./engine.js');
  worker.onerror = () => fail(Error('Не запустился движок. Проверьте версию браузера.'));
  worker.onmessage = safe(async ({ data }) => {
    if (data.fatal) throw Error(data.fatal);
    if (data.ready) {
      catalog = await call('boot');
      const key = localStorage.board;
      await openBoard(
        key === project || catalog.boards.some((b) => b.id === key) ? key : catalog.boards[0].id,
      );
      return;
    }
    const p = pending.get(data.seq);
    pending.delete(data.seq);
    if (p) data.error ? p.bad(Error(data.error)) : p.ok(data.result);
  });
}
boot().catch(fail);
