import { getApiNodeOrigin } from '../../shared/api/client';
import type { RoamingCapability } from '../roaming/types';
import { loadRoamingCapability } from '../roaming/storage';
import type { LocalBoardSnapshot } from './model';
import { loadBoardSnapshot, loadOperationQueue, persistServerSnapshot, serializeLocalState } from './repository';
import { fetchBoardSnapshot } from './snapshot';

// Share only an in-flight HTTP preparation, never a result from a previous opening.
const pending = new Map<string, Promise<LocalBoardSnapshot | null>>();

export function prepareSnapshot(cap: RoamingCapability, before: LocalBoardSnapshot | null) {
  const {boardId, workspaceId, capabilityEpoch, boardTag} = cap;
  const origin = getApiNodeOrigin();
  const key = JSON.stringify([origin, workspaceId, boardId, capabilityEpoch, boardTag]);
  const existing = pending.get(key);
  if (existing) return existing;
  const task = fetchBoardSnapshot(boardId, workspaceId).then(snapshot =>
    serializeLocalState(async () => {
      const active = await loadRoamingCapability(boardId);
      if (origin !== getApiNodeOrigin() || active?.workspaceId !== workspaceId ||
          active.capabilityEpoch !== capabilityEpoch || active.boardKey !== cap.boardKey ||
          snapshot.board.id !== boardId || snapshot.board.workspaceId !== workspaceId) {
        throw new Error('Пока готовилась доска, изменился узел или доступ.');
      }
      // A newer projection wins even if its queue has already been acknowledged.
      const current = await loadBoardSnapshot(boardId);
      if (JSON.stringify(current) !== JSON.stringify(before)) return null;
      return persistServerSnapshot(snapshot, await loadOperationQueue());
    })
  ).finally(() => pending.delete(key));
  pending.set(key, task);
  return task;
}
