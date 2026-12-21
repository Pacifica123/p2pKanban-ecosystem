import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const root = resolve(import.meta.dirname, '..');

function read(relative) {
  return readFileSync(resolve(root, relative), 'utf8');
}

function requireText(relative, needles) {
  const content = read(relative);
  const missing = needles.filter((needle) => !content.includes(needle));
  if (missing.length) {
    throw new Error(`${relative}: отсутствуют ${missing.join(', ')}`);
  }
}

function forbidText(relative, needles) {
  const content = read(relative);
  const present = needles.filter((needle) => content.includes(needle));
  if (present.length) {
    throw new Error(`${relative}: запрещённые фрагменты ${present.join(', ')}`);
  }
}

const packageJson = JSON.parse(read('package.json'));
const packageLock = JSON.parse(read('package-lock.json'));
const appJson = JSON.parse(read('app.json'));
if (
  packageJson.version !== '2.1.3'
  || packageLock.version !== packageJson.version
  || packageLock.packages?.['']?.version !== packageJson.version
  || appJson.expo.version !== packageJson.version
  || appJson.expo.android.versionCode !== 35
) {
  throw new Error('Версии Android package, lock и Expo не согласованы.');
}

const cardContract = read('src/shared/types/api.ts')
  .match(/export interface Card \{([\s\S]*?)\n\}/)?.[1];
if (!cardContract || /\bstatus\??:|\bcompletedAt\??:/.test(cardContract)) {
  throw new Error('Card-контракт всё ещё содержит фиксированное состояние.');
}
const cardEndpoints = read('src/shared/api/endpoints.ts').split('export function getCards', 2)[1]
  ?.split('export function getBoardLabels', 1)[0];
if (!cardEndpoints || /\bstatus\b|completedAt/.test(cardEndpoints)) {
  throw new Error('Card endpoints всё ещё передают фиксированное состояние.');
}

requireText('src/shared/api/endpoints.ts', [
  'updateWorkspace',
  'deleteWorkspace',
  'updateBoard',
  'deleteBoard',
  'updateColumn',
  'deleteColumn',
  'createChecklistItem',
  'deleteChecklistItem',
  'replaceCardLabels',
  'createComment',
  'deleteComment',
  'createWorkspaceInvitation',
  'revokeWorkspaceInvitation',
  'updateWorkspaceMember',
  'removeWorkspaceMember',
]);
requireText('src/features/localFirst/model.ts', [
  "kind: 'board.appearance.update'",
  "kind: 'checklist.create'",
  "kind: 'checklist.update'",
  "kind: 'checklist.delete'",
  "kind: 'checklist.item.create'",
  "kind: 'checklist.item.delete'",
  "kind: 'card.delete'",
  'replaceCreatedChecklist',
  'replaceCreatedChecklistItem',
  'mergeBoardSnapshots',
  'checklistsHydratedAt',
  'checklistTombstones',
  'checklistItemTombstones',
  "status: 'pending' | 'relay_pending' | 'failed'",
  'accessEpoch?',
]);
requireText('src/features/localFirst/delivery.ts', ['hasPendingPublication']);
requireText('src/features/localFirst/useLocalBoard.ts', [
  'commitLocalOperation(',
  'flushReplicaJournal(',
  'publishedOperationIds(',
  'createCardRemote',
  'coordinatorUnavailable(error)',
  'createChecklistItemRemote',
  'deleteChecklistItemRemote',
  'hideCardOnThisDevice',
  'restoreCardOnThisDevice',
  // The board never waits for sync: stored copy first, cancellable work, no busy loop.
  'setHydrated(true);',
  'lifecycle.abort()',
  "materialize: 'defer'",
  "relay.changed || mode === 'full'",
  'pendingKey(operations)',
  'await projectForScreen(',
  'readRetry.current',
  'sendRetry.current',
  '!screenActive',
  'relayPendingCount',
  'capabilityEpoch',
  'canEdit',
]);
// Relay history is verified once per distinct new event, in UI-sized slices.
requireText('src/features/roaming/nostrRelay.ts', ['knownIds', 'mapInSlices(', 'verifyCollected(']);
requireText('src/features/roaming/journal.ts', ['knownWireIds', 'loadScanHints', 'saveScanHints', 'roaming/scan-hint-v1/']);
requireText('src/features/roaming/service.ts', ['await loadScanHints(', 'await saveScanHints(']);
for (const file of ['journal.ts', 'service.ts']) {
  forbidText('src/features/roaming/' + file, ['roaming/pull-cursor/', 'savePullCursor', 'loadPullCursor']);
}
forbidText('src/features/localFirst/useLocalBoard.ts', ['InteractionManager']);
requireText('src/features/roaming/service.ts', [
  "operation: 'board.appearance.put'",
  "return ['checklists']",
  'operationCardId(operation)',
  "operation: 'card.delete'",
]);
requireText('src/features/boards/BoardScreen.tsx', [
  'PanResponder.create',
  'getDropColumnIndex',
  'getEdgeScrollOffset',
  'getAppendPosition',
  'runtime.moveCard',
  'runtime.locallyHiddenCards',
  'BoardAppearanceModal',
  'resolveBoardPalette',
  "BackHandler.addEventListener('hardwareBackPress', leaveBoard)",
  'createBoardExitController(() => navigation.pop())',
  'relayPendingCount',
  'workspaceRole',
  'Только чтение',
]);
requireText('src/features/cards/CardDetailsModal.tsx', [
  'PriorityStars',
  'columnName',
  'runtime.createChecklist',
  'runtime.updateChecklist',
  'runtime.deleteChecklist',
  'replaceCardLabels',
  'createBoardLabel',
  'createComment',
  'runtime.hideCardLocally',
  'Удалить везде',
  'scheduleCardReminder',
  'cancelCardReminder',
  'readOnly',
]);
requireText('src/features/workspaces/WorkspaceAccessScreen.tsx', [
  'owner',
  'member',
  'guest',
  'createWorkspaceInvitation',
  'revokeWorkspaceInvitation',
  'Share.share',
]);
requireText('src/features/roaming/service.ts', [
  'capabilityEpoch',
  'writerPublicKeys',
  'canWrite',
]);
requireText('src/features/roaming/storage.ts', [
  'resetRoamingApplyState',
]);
forbidText('src/features/cards/CardDetailsModal.tsx', [
  'CardStatus',
  'setStatus(',
  'statusOptions',
]);
requireText('src/features/boards/BoardScreen.tsx', [
  'ColorOverrideProvider',
  'runtime.updateAppearance',
]);

requireText('src/features/reminders/service.ts', [
  'SchedulableTriggerInputTypes.DATE',
  'timezoneOffset',
  'reconcileCardReminders',
  'cancelAllCardReminders',
]);
requireText('src/features/appearance/AppearanceProvider.tsx', [
  'getMyAppearance',
  'updateMyAppearance',
  'PENDING_KEY',
]);
requireText('app.json', [
  'android.permission.POST_NOTIFICATIONS',
  'android.permission.SCHEDULE_EXACT_ALARM',
  'expo-notifications',
]);
requireText('android/app/src/main/AndroidManifest.xml', [
  'android.permission.POST_NOTIFICATIONS',
  'android.permission.SCHEDULE_EXACT_ALARM',
]);

requireText('src/features/roaming/merge.ts', [
  "event.operation === 'board.appearance.put'",
  "event.operation === 'card.delete'",
  'tombstones[event.entityId]',
]);
requireText('src/features/localFirst/localVisibility.ts', [
  'applyLocalCardVisibility',
  'reconcileHiddenCardsWithCoordinator',
]);
requireText('src/features/sync/syncService.ts', [
  "appVersion: '1.0.0'",
]);
requireText('src/shared/debug/debugMode.ts', ['setJournalDebugMode', 'TAIL_LINES']);
// Relay deadlines: opening, silence between frames and the whole exchange are separate (2026-10-22).
requireText('src/features/roaming/nostrRelay.ts', ['RELAY_OPEN_TIMEOUT_MS', 'RELAY_QUIET_TIMEOUT_MS', 'RELAY_TOTAL_TIMEOUT_MS']);
requireText('src/features/acceptance/mobileSteps.ts', ['resetNodeReach();']);
requireText('src/features/settings/SettingsScreen.tsx', ["navigation.navigate('DebugJournal')"]);
requireText('android/app/build.gradle', [
  'versionCode 35',
  'versionName "2.1.3"',
]);

console.log('OK: Android CRUD, reminders, appearance, roaming, versions and drag contract are aligned');

forbidText('src/features/localFirst/useLocalBoard.ts', ['ждём подтверждения исходным узлом', 'relayOperationIsInCoordinatorSnapshot']);
// The device-link pack is megabytes: opened only in slices, never on a tap or a list refresh.
requireText('src/features/deviceLink/service.ts', ['decryptPackSliced', 'prepared-info', 'NEARBY_TIMEOUT_MS']);
forbidText('src/features/deviceLink/service.ts', ['decryptPack(', 'encryptPack(', 'await fetch(`']);
requireText('src/features/boards/BoardsScreen.tsx', ['!focused', 'primedKey']);
requireText('index.ts', ['installStallWatch()']);
// A node that cannot answer costs nothing; the stall watch names what was in flight
// and keeps a black box on disk (docs/architecture/stall-watch-20261020.md).
requireText('src/shared/api/client.ts', ['nodeBlock(nodeOrigin)', 'noteNodeSilent()', 'inFlightRequests']);
requireText('src/shared/lib/stallWatch.ts', ['writeBlackBox', 'previousRunVerdict', 'describePause']);
requireText('src/features/appearance/AppearanceProvider.tsx', ['isNetworkError(error)', 'sendingRef']);
