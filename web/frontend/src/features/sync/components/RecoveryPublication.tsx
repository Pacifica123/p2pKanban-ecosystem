import { useState } from 'react';
import { useQuery } from '@tanstack/react-query';
import { apiRequest } from '@/shared/api/client';

export type Publication = {
  enabled: boolean;
  pending: boolean;
  head: string | null;
  seq: number | null;
  at: string | null;
  error: string | null;
  attempts: number;
  owner?: boolean;
  early?: boolean;
  discovery?: boolean;
  reserves?: number;
  copies?: number;
  required?: number;
};

export function describePublication(s: Publication) {
  if (!s.enabled) return 'Публикация через реле отключена';
  if (s.error === 'ineligible')
    return 'Узел пока не может публиковать эту доску';
  if (s.copies && s.required && s.copies < s.required)
    return `Полную версию приняло ${s.copies} из ${s.required} реле · продолжаем копирование`;
  if (s.error === 'quorum') return 'Недостаточно подтверждений реле · повторим';
  if (s.error) return 'Публикация не завершена · повторим';
  if (s.pending || !s.head || !s.at) return 'Версия узла ожидает публикации';
  return (
    'Реле подтвердили публикацию узла · ' + new Date(s.at).toLocaleTimeString()
  );
}

export function RecoveryPublication({ boardId }: { boardId: string }) {
  const [notice, setNotice] = useState('');
  const [saving, setSaving] = useState(false);
  const { data, isError, refetch } = useQuery({
    queryKey: ['recovery-publication', boardId],
    queryFn: () => apiRequest<Publication | null>(`/sync/recovery/${boardId}`),
    retry: false,
    refetchInterval: 5000,
    refetchIntervalInBackground: false,
  });
  async function toggle(key: 'early' | 'discovery') {
    if (!data || saving) return;
    const active = !!data[key];
    const message =
      key === 'early'
        ? active
          ? 'Для следующих версий снова ждать подтверждения страниц от всех необходимых реле?'
          : 'Открывать полную версию для чтения уже на одном реле? Узел продолжит копирование до заданного числа подтверждений.'
        : active
          ? 'Остановить поиск? Уже добавленные адреса останутся в кольце.'
          : 'Разрешить узлу проверять relay.nostr.net и relay.nos.social, добавлять их в кольцо и отправлять туда зашифрованные данные? Реле увидят сетевой адрес и метаданные.';
    if (
      !window.confirm(
        message + ' Настройка действует на все ваши пространства на этом узле.',
      )
    )
      return;
    setSaving(true);
    setNotice('');
    try {
      await apiRequest('/sync/recovery/' + boardId, {
        method: 'POST',
        body: JSON.stringify({
          early: !!data.early,
          discovery: !!data.discovery,
          [key]: !active,
        }),
      });
      await refetch();
    } catch (error) {
      setNotice(
        error instanceof Error
          ? error.message
          : 'Не удалось сохранить настройку.',
      );
    } finally {
      setSaving(false);
    }
  }
  const title = data?.head
    ? `Последнее подтверждение · ${data.head} · seq ${data.seq}. Доставка на другие устройства проверяется отдельно.`
    : 'Статус версии на сервере. Локальная очередь браузера учитывается отдельно.';
  return (
    <div>
      <small className="muted" role="status" title={title}>
        {isError || !data
          ? 'Статус публикации неизвестен'
          : describePublication(data)}
      </small>
      {data?.owner && data.enabled && (
        <details>
          <summary style={{ cursor: 'pointer', fontSize: '0.8rem' }}>
            Маршруты · резервных адресов {data.reserves ?? 0}
          </summary>
          <div style={{ display: 'flex', gap: '0.5rem', flexWrap: 'wrap' }}>
            <button
              type="button"
              disabled={saving}
              onClick={() => void toggle('early')}
              aria-pressed={!!data.early}
            >
              Чтение с одной копией · {data.early ? 'вкл' : 'выкл'}
            </button>
            <button
              type="button"
              disabled={saving}
              onClick={() => void toggle('discovery')}
              aria-pressed={!!data.discovery}
            >
              Автоподбор · {data.discovery ? 'вкл' : 'выкл'}
            </button>
          </div>
          {notice && <small role="alert">{notice}</small>}
        </details>
      )}
    </div>
  );
}
