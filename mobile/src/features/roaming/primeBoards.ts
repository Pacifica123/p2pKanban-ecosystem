import { recoverFromWriters, recoveryDigest } from './recovery';
import { applyLocalCardVisibility, loadLocallyHiddenCards } from '../localFirst/localVisibility';
import type { Board } from '../../shared/types/api';
import { getApiNodeOrigin } from '../../shared/api/client';
import { isPrivateNodeOrigin } from '../connection/connection';
import {
  loadBoardSnapshot,
  loadOperationQueue,
  persistServerSnapshot,
  persistBoardAndQueue,
  serializeLocalState,
} from '../localFirst/repository';
import { fetchBoardSnapshot } from '../localFirst/snapshot';
import {
  recoverLocalReplica,
  installRoamingCapability,
  getRoamingAuthorPublicKey,
  loadRoamingCapability,
  publishBoardSnapshot,
  pullRoamingBoard,
} from './service';
import { provisionRoamingBoard } from '../../shared/api/endpoints';

export interface PrimeBoardsResult {
  ready: number;
  prepared: number;
  failed: number;
}

export async function primeBoard(workspaceId: string, board: Board, preferLan = false) {
  const [local, storedCapability] = await Promise.all([
    loadBoardSnapshot(board.id),
    loadRoamingCapability(board.id),
  ]);
  // Enrollment is not a recurring liveness check of another peer.
  if (storedCapability) {
    if (local?.checklistsHydratedAt) return 'ready' as const;
    if (preferLan && isPrivateNodeOrigin(getApiNodeOrigin())) {
      try {
        const snapshot = await fetchBoardSnapshot(board.id, workspaceId);
        await serializeLocalState(async () => persistServerSnapshot(snapshot, await loadOperationQueue()));
        return 'prepared' as const;
      } catch { /* LAN node unavailable: use autonomous relay replica */ }
    }
    const recovered = await pullRoamingBoard(storedCapability, local);
    if (!recovered.snapshot) throw new Error('Relay ещё не содержит базового снимка доски.');
    await serializeLocalState(async () => persistServerSnapshot(recovered.snapshot!, await loadOperationQueue()));
    return 'prepared' as const;
  }
  const authorPublicKey = await getRoamingAuthorPublicKey();
  const provisioned = await provisionRoamingBoard(board.id, authorPublicKey);
  const capability = provisioned;
  await installRoamingCapability(capability);
  if (local?.checklistsHydratedAt) return 'ready' as const;

  const snapshot = await fetchBoardSnapshot(board.id, workspaceId);
  const merged = await serializeLocalState(async () => persistServerSnapshot(snapshot, await loadOperationQueue()));
  if (capability.canWrite) await publishBoardSnapshot(capability, merged).catch(() => undefined);
  return 'prepared' as const;
}

// On the remote catalog, also repair hydrated replicas. A stale local
// hydratedAt only proves that the board was usable once. Preserve all queued
// intents and let the board screen merge them under its normal local lock.
async function primeRemoteBoard(workspaceId: string, board: Board) {
  const cap = await loadRoamingCapability(board.id);
  if (cap?.workspaceId === workspaceId) {
    const local = await loadBoardSnapshot(board.id);
    try {
      const result = await recoverFromWriters(cap,local);
      const ready = await serializeLocalState(async () => {
        const queue = await loadOperationQueue();
        if (queue.some(op => op.boardId === board.id)) return false;
        const restored = await recoverLocalReplica(cap,local);
        if (!restored || result.incomplete) return false;
        const digest = recoveryDigest(restored);
        if (!result.targets.every(t => t === digest)) return false;
        const visible = applyLocalCardVisibility(restored,await loadLocallyHiddenCards(board.id));
        await persistBoardAndQueue(visible,queue);
        return true;
      });
      if (ready) return 'prepared' as const;
    } catch { /* Older writers still use the ordinary stream. */ }
  }
  return primeBoard(workspaceId,board,false);
}

export async function primeWorkspaceBoards(
  workspaceId: string,
  boards: Board[],
  preferLan = false,
): Promise<PrimeBoardsResult> {
  const result: PrimeBoardsResult = { ready: 0, prepared: 0, failed: 0 };
  for (let index = 0; index < boards.length; index += 2) {
    const batch = boards.slice(index, index + 2);
    const settled = await Promise.allSettled(
      batch.map((board) => preferLan ? primeBoard(workspaceId,board,true) : primeRemoteBoard(workspaceId,board)),
    );
    for (const item of settled) {
      if (item.status === 'rejected') result.failed += 1;
      else result[item.value] += 1;
    }
  }
  return result;
}
