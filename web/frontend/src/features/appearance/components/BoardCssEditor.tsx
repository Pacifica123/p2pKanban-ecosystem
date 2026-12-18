import { useState } from 'react';
import { previewCss, cssKey, readCss } from '@/shared/appearance/boardCss';
import type { BoardAppearanceSettings } from '@/shared/types/api';
import { BoardAppearancePreview } from './AppearancePreview';

const sample = `.board { background: #171d29; border: 1px solid #465269; }
.board-title { color: #97e4ce; font: bold 22px Georgia, serif; }
.column { background: #273246; border: 1px solid #47556e; }
.column:nth-child(2) { background: #22403e; }
.column-card__header { background: none; }
.column-title { color: #def6ff; letter-spacing: 1px; }
.card { background: #141d2a; border: 1px solid #45536b; border-radius: 9px; }
.card-title { font-family: "Inter", sans-serif; color: white; }
.description { color: #b7c5de; font-size: 13px; }
.date { color: #ffda96; border-color: #966c34; }
.checklist { gap: 8px; }
.count { color: #97e4ce; }
.track { background: #344259; }
.progress { background: #65d8bb; }`;

export function BoardCssEditor({ id, appearance }: { id: string; appearance: BoardAppearanceSettings }) {
  const [saved, setSaved] = useState(() => readCss(id));
  const [draft, setDraft] = useState(saved);
  const [message, setMessage] = useState('');
  const [{ rules, error }, setPreview] = useState(() => previewCss(saved));

  function edit(value: string) {
    setDraft(value);
    setPreview(previous => previewCss(value, previous.rules));
    setMessage('');
  }
  function save() {
    try {
      if (draft) localStorage.setItem(cssKey(id), draft);
      else localStorage.removeItem(cssKey(id));
      setSaved(draft);
      setMessage(draft ? 'CSS сохранён' : 'CSS удалён');
    } catch { setMessage('Не удалось записать CSS в хранилище браузера'); }
  }

  return <div style={{ minWidth: 0, display: 'grid', gap: 12, alignContent: 'start' }}>
    <details className="appearance-preview-card">
      <summary style={{ cursor: 'pointer' }}>CSS доски{draft !== saved && ' · есть изменения'}</summary>
      <p className="muted">Только в этом браузере. Сохраняется отдельно. Шрифты берутся с устройства.
        Номер колонки задаёт её позицию слева.</p>
      <textarea aria-label="CSS доски" spellCheck={false} rows={10} maxLength={16384}
        style={{ width: '100%', fontFamily: 'monospace', resize: 'vertical', boxSizing: 'border-box' }}
        placeholder={sample} value={draft} onChange={event => edit(event.target.value)} />
      <div className="row-actions">
        <button type="button" className="button button--primary" disabled={!!error || saved === draft} onClick={save}>Сохранить CSS</button>
        <button type="button" className="button" onClick={() => edit(saved)}>Отменить</button>
        <button type="button" className="button" onClick={() => edit('')}>Очистить</button>
        <button type="button" className="button" onClick={() => edit(draft ? draft + '\n' + sample : sample)}>Добавить пример</button>
      </div>
      <div role="status">{error ? error + ' · Показан последний корректный вариант.' : message}</div>
      <details><summary>Селекторы и свойства</summary>
        <pre style={{ whiteSpace: 'pre-wrap' }}>{sample}</pre>
        <p>Доступны фон, цвет, рамки, тени, шрифт, оформление текста, padding и gap. Приоритет !important добавляется автоматически. Без URL, @import и внешних шрифтов.</p>
      </details>
    </details>
    <div data-css-preview="" style={{ minWidth: 0 }}>
      <style>{rules}</style>
      <BoardAppearancePreview appearance={appearance} />
    </div>
  </div>;
}
