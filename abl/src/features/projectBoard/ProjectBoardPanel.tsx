import { useEffect, useMemo, useRef, useState } from 'react';
import type { ProjectBoardPayload } from '../../shared/api/types';
import { ErrorDetails } from '../../shared/errorReport/ErrorDetails';
import { getProjectBoard } from './api';
import { projectBoardColumns, projectBoardLine, type ProjectBoardCard } from './model';

// contracts/project-board/1: the board the ecosystem develops on, compiled into
// abl, read-only and outside the profile, so connecting devices never copies it.
export function ProjectBoardPanel() {
  const [board, setBoard] = useState<ProjectBoardPayload | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [openCardId, setOpenCardId] = useState<string | null>(null);
  const columns = useMemo(() => (board ? projectBoardColumns(board.raw) : []), [board]);

  function load(open: boolean) {
    if (!open || board) return;
    getProjectBoard()
      .then((value) => { setBoard(value); setError(null); })
      .catch((reason: unknown) => setError(reason instanceof Error ? reason.message : String(reason)));
  }

  return (
    <details className="project-board" onToggle={(event) => load(event.currentTarget.open)}>
      <summary>
        <span className="kicker">Доска проекта · только чтение</span>
        <strong>{board ? projectBoardLine(board) : 'Встроена в abl, открывается без сети'}</strong>
      </summary>
      <p className="project-board__note">
        Доска, на которой p2pKanban ведёт свою разработку. Она встроена в приложение и не входит в ваши пространства,
        поэтому подключение устройств её не размножает. Правки приходят патчами в репозиторий.
      </p>
      {error ? <div className="error-banner" role="alert">{error}<ErrorDetails message={error} /></div> : null}
      {board && !error ? (
        <div className="project-board__columns">
          {columns.map((column) => (
            <section key={column.id} className="project-board__column" aria-label={column.name}>
              <h3>{column.name} <span className="count">{column.cards.length}</span></h3>
              {column.cards.map((card) => (
                <ProjectBoardTile
                  key={card.id}
                  card={card}
                  open={openCardId === card.id}
                  onToggle={() => setOpenCardId((current) => (current === card.id ? null : card.id))}
                />
              ))}
            </section>
          ))}
        </div>
      ) : null}
    </details>
  );
}

function ProjectBoardTile({ card, open, onToggle }: { card: ProjectBoardCard; open: boolean; onToggle: () => void }) {
  return (
    <article className="project-board__card">
      <button type="button" className="project-board__card-title" aria-expanded={open} onClick={onToggle}>{card.title}</button>
      {card.labels.length ? (
        <div className="project-board__labels">
          {card.labels.map((label) => (
            <span key={label.name} style={{ borderColor: label.color }}><i style={{ background: label.color }} />{label.name}</span>
          ))}
        </div>
      ) : null}
      <small>
        {card.total ? `чек-лист ${card.done}/${card.total}` : ''}
        {card.total && card.comments.length ? ' · ' : ''}
        {card.comments.length ? `комментариев: ${card.comments.length}` : ''}
      </small>
      {open ? (
        <ProjectDialog card={card} close={onToggle} />
      ) : null}
    </article>
  );
}

function ProjectDialog({ card, close }: { card: ProjectBoardCard; close: () => void }) {
  const ref = useProjectDialog();
  return (
    <dialog ref={ref} className="project-reader" aria-label={card.title} onCancel={close}
      onClick={event => { if (event.target === event.currentTarget) close(); }}>
        <div className="project-reader-body project-board__details">
          <div className="project-head"><strong>{card.title}</strong><button type="button" onClick={close} aria-label="Закрыть">×</button></div>
          <p className="project-board__body">{card.description || 'Без описания.'}</p>
          {card.checklists.map((checklist) => (
            <div className="project-board-checklist" key={checklist.id}>
              <strong>{checklist.title}</strong>
              <ul>
                {checklist.items.map((item) => (
                  <ProjectItem key={item.id} item={item} />
                ))}
              </ul>
            </div>
          ))}
          {card.comments.map((comment) => (
            <p key={comment.id} className="project-board__comment">
              {comment.createdAt ? <small>{comment.createdAt.slice(0, 10)}</small> : null}
              {comment.body}
            </p>
          ))}
        </div>
    </dialog>
  );
}

function ProjectItem({ item }: { item: { title: string; isDone: boolean } }) {
  const [name, ...notes] = item.title.split('\n');
  const label = name.replace(/^\[[a-z0-9+-]+\] (?=\[)/, '');
  return (
    <li className={item.isDone ? 'is-done' : ''}>
      <input type="checkbox" checked={item.isDone} disabled aria-label={label} />
      {notes.length ? (
        <details>
          <summary>{label}</summary>
          <div className="project-note">{notes.join('\n')}</div>
        </details>
      ) : <span>{label}</span>}
    </li>
  );
}

function useProjectDialog() {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (dialog.showModal) dialog.showModal();
    else dialog.setAttribute('open', '');
    return () => dialog.close?.();
  }, []);
  return ref;
}
