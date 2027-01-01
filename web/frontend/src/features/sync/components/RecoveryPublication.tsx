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
};

export function describePublication(s: Publication) {
  if (!s.enabled) return 'Публикация через реле отключена';
  if (s.error === 'ineligible') return 'Узел пока не может публиковать эту доску';
  if (s.error === 'quorum') return 'Недостаточно подтверждений реле · повторим';
  if (s.error) return 'Публикация не завершена · повторим';
  if (s.pending || !s.head || !s.at) return 'Версия узла ожидает публикации';
  return 'Реле подтвердили публикацию узла · ' + new Date(s.at).toLocaleTimeString();
}

export function RecoveryPublication({ boardId }: { boardId: string }) {
  const { data, isError } = useQuery({
    queryKey: ['recovery-publication', boardId],
    queryFn: () => apiRequest<Publication | null>(`/sync/recovery/${boardId}`),
    retry: false,
    refetchInterval: 5000,
    refetchIntervalInBackground: false,
  });
  const title = data?.head
    ? `Последнее подтверждение · ${data.head} · seq ${data.seq}. Доставка на другие устройства проверяется отдельно.`
    : 'Статус версии на сервере. Локальная очередь браузера учитывается отдельно.';
  return (
    <small className="muted" role="status" title={title}>
      {isError || !data ? 'Статус публикации неизвестен' : describePublication(data)}
    </small>
  );
}
