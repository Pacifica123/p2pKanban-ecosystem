import {BoardFinder} from './BoardFinder';
import {useAppearance} from '../appearance/AppearanceProvider';
import { orderedColumnsById } from '../../shared/lib/cardOrder';
import {getAdjacentPosition} from './cardDrag';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useFocusEffect, useIsFocused } from '@react-navigation/native';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Alert,
  BackHandler,
  PanResponder,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
  useWindowDimensions,
} from 'react-native';

import { useAuth } from '../auth/AuthProvider';
import { useNetwork } from '../../app/NetworkProvider';
import { ColorOverrideProvider } from '../../app/ColorOverrideProvider';
import type { RootStackParamList } from '../../app/navigation/types';
import {
  boardPaletteFromApp,
  radius,
  spacing,
  type AppColors,
  useAppColors,
  useResolvedTheme,
} from '../../app/theme';
import {
  createColumn,
  deleteColumn,
  updateColumn,
} from '../../shared/api/endpoints';
import type { BoardAppearanceSettings, BoardColumn, Card } from '../../shared/types/api';
import { formatCountRu } from '../../shared/lib/russian';
import {
  Button,
  Field,
  FormModal,
  InlineNotice,
  Screen,
  ScreenHeader,
  StateView,
} from '../../shared/ui/primitives';
import { CardDetailsModal } from '../cards/CardDetailsModal';
import { BoardAppearanceModal } from '../appearance/BoardAppearanceModal';
import {
  defaultBoardAppearance,
  resolveBoardPalette,
  validHex,
  type BoardPalette,
} from '../appearance/boardTheme';
import { useLocalBoard } from '../localFirst/useLocalBoard';
import {
  getAppendPosition,
  getDropColumnIndex,
  getEdgeScrollOffset,
} from './cardDrag';
import { createBoardExitController } from './boardExit';

type Props = NativeStackScreenProps<RootStackParamList, 'Board'>;

const priorityStars: Record<string, string> = {
  low: '★',
  medium: '★★',
  high: '★★★',
  urgent: '★★★★',
};

function DragHandle({
  onStart,
  onMove,
  onEnd,
  onCancel,
}: {
  onStart: (pageX: number, pageY: number) => void;
  onMove: (pageX: number, pageY: number) => void;
  onEnd: () => void;
  onCancel: () => void;
}) {
  const colors = useAppColors();
  const responder = useMemo(() => PanResponder.create({
    onStartShouldSetPanResponder: () => true,
    onMoveShouldSetPanResponder: () => true,
    onPanResponderGrant: (event) => {
      onStart(event.nativeEvent.pageX, event.nativeEvent.pageY);
    },
    onPanResponderMove: (event) => {
      onMove(event.nativeEvent.pageX, event.nativeEvent.pageY);
    },
    onPanResponderRelease: onEnd,
    onPanResponderTerminate: onCancel,
    onPanResponderTerminationRequest: () => false,
  }), [onCancel, onEnd, onMove, onStart]);

  return (
    <View
      {...responder.panHandlers}
      accessibilityRole="adjustable"
      accessibilityLabel="Перетащить карточку"
      style={[styles.dragHandle, { backgroundColor: colors.surfaceMuted }]}
    >
      <Text style={[styles.dragHandleText, { color: colors.muted }]}>≡</Text>
    </View>
  );
}

function formatCardDate(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleDateString('ru-RU', { day: '2-digit', month: 'short' });
}

export function CardPreview({
  card,
  appearance,
  palette,
  operationState,
  draggable,
  onPress, onMoveUp, onMoveDown,
  onDragStart,
  onDragMove,
  onDragEnd,
  onDragCancel,
}: {
  card: Card;
  appearance: BoardAppearanceSettings;
  palette: BoardPalette;
  operationState: 'pending' | 'failed' | null;
  draggable: boolean;
  onMoveUp?:()=>void;onMoveDown?:()=>void;
  onPress: () => void;
  onDragStart: (pageX: number, pageY: number) => void;
  onDragMove: (pageX: number, pageY: number) => void;
  onDragEnd: () => void;
  onDragCancel: () => void;
}) {
  const colors = useAppColors();
  const checklistItems = card.checklistItemCount || 0;
  const completedChecklistItems = Math.min(
    card.checklistCompletedItemCount || 0,
    checklistItems,
  );
  const checklistProgress = checklistItems
    ? completedChecklistItems / checklistItems
    : 0;
  return (
    <View
      style={[
        styles.card,
        {
          backgroundColor: palette.card,
          ...(card.priority && {
            borderLeftWidth: 3,
            borderLeftColor: card.priority === 'urgent' ? colors.danger
              : card.priority === 'high' ? colors.warning : card.priority === 'medium' ? palette.accent : palette.muted,
          }),
          borderColor: operationState === 'failed' ? colors.danger : palette.border,
        },
      ]}
    >
      <Pressable
        accessibilityRole="button"
        accessibilityLabel={`Открыть карточку ${card.title}`}
        onPress={onPress}
        style={({pressed}) => [StyleSheet.absoluteFill, {
          backgroundColor: pressed ? palette.border : 'transparent',
          borderRadius: radius.sm,
        }]}
      />
      {(onMoveUp || onMoveDown) && (
        <View pointerEvents="box-none" style={{flexDirection:'row',justifyContent:'flex-end'}}>
          <Button label="↑" accessibilityLabel={`Поднять ${card.title}`} compact disabled={!onMoveUp} onPress={()=>onMoveUp?.()}/>
          <Button label="↓" accessibilityLabel={`Опустить ${card.title}`} compact disabled={!onMoveDown} onPress={()=>onMoveDown?.()}/>
        </View>
      )}
      <View pointerEvents="box-none" style={styles.cardHeader}>
        <View pointerEvents="none" style={styles.cardOpenArea}>
          <Text style={[styles.cardTitle, { color: palette.text }]}>{card.title}</Text>
        </View>
        {draggable ? (
          <DragHandle
            onStart={onDragStart}
            onMove={onDragMove}
            onEnd={onDragEnd}
            onCancel={onDragCancel}
          />
        ) : null}
      </View>
      <View pointerEvents="none" style={styles.cardBody}>
        {appearance.showCardDescription && appearance.cardPreviewMode !== 'compact' && card.description ? (
          <Text
            style={[styles.cardDescription, { color: palette.muted }]}
            numberOfLines={3}
          >
            {card.description}
          </Text>
        ) : null}
        {appearance.showChecklistProgress && checklistItems ? (
          <View style={styles.cardProgress}>
            <View style={[styles.cardProgressTrack, { backgroundColor: palette.border }]}>
              <View
                style={[
                  styles.cardProgressFill,
                  {
                    backgroundColor: checklistProgress === 1 ? colors.success : palette.accent,
                    width: `${Math.round(checklistProgress * 100)}%`,
                  },
                ]}
              />
            </View>
            <Text style={[styles.cardProgressText, { color: palette.muted }]}>
              {completedChecklistItems}/{checklistItems}
            </Text>
          </View>
        ) : null}
        {Boolean(card.priority || card.isArchived || operationState || card.commentCount ||
          (appearance.showCardDates && (card.dueAt || card.startAt))) && <View style={styles.cardMeta}>
          {card.commentCount ? <Text style={[styles.metaText, {color:palette.muted}]}>
            {formatCountRu(card.commentCount, 'комментарий', 'комментария', 'комментариев')}
          </Text> : null}
          {appearance.showCardDates && card.startAt ? (
            <Text style={[styles.metaText, { color: palette.muted }]}>
              с {formatCardDate(card.startAt)}
            </Text>
          ) : null}
          {appearance.showCardDates && card.dueAt ? (
            <Text style={[styles.metaText, { color: palette.muted }]}>
              до {formatCardDate(card.dueAt)}
            </Text>
          ) : null}
          {card.isArchived ? (
            <Text style={[styles.metaText, { color: colors.warning }]}>В архиве</Text>
          ) : null}
          {card.priority ? (
            <Text style={[
              styles.metaText,
              { color: card.priority === 'urgent' ? colors.danger : palette.muted },
            ]}>
              {priorityStars[card.priority] || card.priority}
            </Text>
          ) : null}
          {operationState ? (
            <Text style={[styles.metaText, { color: operationState === 'failed' ? colors.danger : colors.warning }]}>
              {operationState === 'failed' ? 'Нужна проверка' : 'Ждёт подтверждения'}
            </Text>
          ) : null}
        </View>}
      </View>
    </View>
  );
}

export function BoardScreen({ navigation, route }: Props) {
  const {
    workspaceId,
    boardId,
    boardName,
    workspaceRole = 'member',
    accessEpoch = 1,
  } = route.params;
  const {preferences} = useAppearance();
  const [finder, setFinder] = useState(false);
  const [menu, setMenu] = useState(false);
  const [reorder, setReorder] = useState(false);
  const cardLists = useRef(new Map<string, ScrollView>());
  const creating = useRef(false);
  const [prioritySort,setPrioritySort]=useState<Record<string,boolean>>({});
  const reorderBusy=useRef(false);
  const canEdit = workspaceRole === 'owner' || workspaceRole === 'member';
  const colors = useAppColors();
  const resolvedTheme = useResolvedTheme();
  const { width, height } = useWindowDimensions();
  const { isOnline } = useNetwork();
  const {user: draftOwner} = useAuth();
  const commentDrafts = useMemo(() => new Map<string,string>(), [workspaceId, boardId, accessEpoch, draftOwner?.id]);
  const focused = useIsFocused();
  // History and other covering screens pause the periodic sync of this board.
  const runtime = useLocalBoard(boardId, workspaceId, accessEpoch, canEdit, { active: focused });
  const exitController = useMemo(
    () => createBoardExitController(() => navigation.pop()),
    [navigation],
  );
  const leaveBoard = useCallback(() => exitController.leave(), [exitController]);
  const columnsScrollRef = useRef<ScrollView>(null);
  const scrollOffsetRef = useRef(0);
  const lastEdgeScrollAtRef = useRef(0);
  const dragRef = useRef<{
    cardId: string;
    sourceColumnId: string;
    targetColumnId: string;
    pageX: number;
    pageY: number;
  } | null>(null);
  const [createCardColumnId, setCreateCardColumnId] = useState<string | null>(null);
  const [quick, setQuick] = useState(false);
  const [newCardTitle, setNewCardTitle] = useState('');
  const [newCardDescription, setNewCardDescription] = useState('');
  const [selectedCardId, setSelectedCardId] = useState<string | null>(null);
  const [columnModal, setColumnModal] = useState(false);
  const [editingColumn, setEditingColumn] = useState<BoardColumn | null>(null);
  const [newColumnName, setNewColumnName] = useState('');
  const [newColumnDescription, setNewColumnDescription] = useState('');
  const [formBusy, setFormBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [showArchived, setShowArchived] = useState(false);
  const [showLocallyHidden, setShowLocallyHidden] = useState(false);
  const [appearanceModal, setAppearanceModal] = useState(false);
  const [appearanceBusy, setAppearanceBusy] = useState(false);
  const [appearanceError, setAppearanceError] = useState<string | null>(null);
  const [dragState, setDragState] = useState<typeof dragRef.current>(null);

  useFocusEffect(useCallback(() => {
    exitController.reset();
    const subscription = BackHandler.addEventListener('hardwareBackPress', leaveBoard);
    return () => subscription.remove();
  }, [exitController, leaveBoard]));

  const snapshot = runtime.snapshot;
  const appearance = snapshot?.appearance || defaultBoardAppearance(boardId);
  const boardPalette = useMemo(
    () => resolveBoardPalette(appearance, resolvedTheme, boardPaletteFromApp(colors)),
    [appearance, colors, resolvedTheme],
  );
  const followsAppTheme = appearance.themePreset === 'system'
    && !validHex(appearance.customProperties?.accentColor);
  const boardModalColors = useMemo<AppColors>(() => (followsAppTheme ? colors : {
    ...colors,
    background: boardPalette.background,
    surface: boardPalette.card,
    surfaceMuted: boardPalette.column,
    border: boardPalette.border,
    text: boardPalette.text,
    muted: boardPalette.muted,
    accent: boardPalette.accent,
    accentText: boardPalette.accent,
    onAccent: boardPalette.background,
    accentSoft: /^#[0-9a-f]{6}$/i.test(boardPalette.accent)
      ? `${boardPalette.accent}26`
      : colors.accentSoft,
  }), [boardPalette, colors, followsAppTheme]);
  const columns = useMemo(
    () => [...(snapshot?.columns || [])].sort((left, right) => left.position - right.position),
    [snapshot?.columns],
  );
  const displayedCards = useMemo(
    () => (snapshot?.cards || []).filter((card) => showArchived || !card.isArchived),
    [showArchived, snapshot?.cards],
  );
  const cardsByColumn = useMemo(
    () => orderedColumnsById(displayedCards, prioritySort),
    [displayedCards, prioritySort],
  );
  // Ordinary card deltas can precede their column. Keep these cards
  // accessible without inserting a synthetic column into the replica.
  const unmapped = useMemo(() => {
    const ids = new Set(columns.map((c) => c.id));
    return displayedCards.filter((c) => !ids.has(c.columnId));
  }, [columns, displayedCards]);
  const selectedCard = useMemo(
    () => selectedCardId == null ? null : snapshot?.cards.find((card) => card.id === selectedCardId) || null,
    [selectedCardId, snapshot?.cards],
  );
  const columnWidth = appearance.columnDensity === 'compact'
    ? Math.min(Math.max(width - 68, 258), 310)
    : Math.min(Math.max(width - 48, 282), 370);
  const columnStride = columnWidth + spacing.sm;
  function jump(index: number) {
    setFinder(false);
    columnsScrollRef.current?.scrollTo({x: index * columnStride, animated: !preferences.reduceMotion});
  }
  useEffect(() => {
    if (createCardColumnId && snapshot && !columns.some(column => column.id === createCardColumnId)) {
      setCreateCardColumnId(null);
      setQuick(false);
      setFormError('Колонка удалена. Выберите другую для сохранения черновика.');
    }
  }, [columns, createCardColumnId, snapshot]);
  function toggleComposer(id: string) {
    if (formBusy) return;
    if (createCardColumnId && id !== createCardColumnId && (newCardTitle.trim() || newCardDescription.trim())) {
      setQuick(false);
      return;
    }
    const close = quick && createCardColumnId === id;
    if (close) { setNewCardTitle(''); setNewCardDescription(''); }
    else cardLists.current.get(id)?.scrollTo({y:0,animated:false});
    setFormError(null);
    setQuick(!close);
    setCreateCardColumnId(close ? null : id);
  }

  useEffect(() => {
    const focusCardId = route.params.focusCardId;
    if (!focusCardId || !snapshot?.cards.some((card) => card.id === focusCardId)) return;
    setSelectedCardId(focusCardId);
    navigation.setParams({ focusCardId: undefined });
  }, [navigation, route.params.focusCardId, snapshot?.cards]);

  async function saveAppearance(input: Parameters<typeof runtime.updateAppearance>[0]) {
    if (!canEdit || appearanceBusy) return;
    setAppearanceBusy(true);
    setAppearanceError(null);
    try {
      await runtime.updateAppearance(input);
      setAppearanceModal(false);
    } catch (error) {
      setAppearanceError(error instanceof Error
        ? error.message
        : 'Не удалось сохранить оформление доски.');
    } finally {
      setAppearanceBusy(false);
    }
  }

  async function submitCard() {
    if (!canEdit || !createCardColumnId || !newCardTitle.trim() || formBusy || creating.current) return;
    creating.current = true;
    setFormBusy(true);
    setFormError(null);
    try {
      await runtime.createCard({
        title: newCardTitle.trim(),
        description: newCardDescription || undefined,
        columnId: createCardColumnId,
      });
      setQuick(false);
      setCreateCardColumnId(null);
      setNewCardTitle('');
      setNewCardDescription('');
    } catch (error) {
      setFormError(error instanceof Error ? error.message : 'Не удалось создать карточку.');
    } finally {
      creating.current = false;
      setFormBusy(false);
    }
  }

  async function submitColumn() {
    if (!canEdit || !newColumnName.trim() || formBusy) return;
    setFormBusy(true);
    setFormError(null);
    try {
      if (editingColumn) {
        await updateColumn(boardId, editingColumn.id, {
          name: newColumnName.trim(),
          description: newColumnDescription.trim() || null,
        });
      } else {
        await createColumn(boardId, {
          name: newColumnName.trim(),
          description: newColumnDescription.trim() || undefined,
          position: columns.reduce(
            (highest, column) => Math.max(highest, column.position),
            0,
          ) + 1000,
        });
      }
      setColumnModal(false);
      setEditingColumn(null);
      setNewColumnName('');
      setNewColumnDescription('');
      // The modal closes now; the board catches up in the background.
      void runtime.refresh();
    } catch (error) {
      setFormError(error instanceof Error ? error.message : 'Не удалось сохранить колонку.');
    } finally {
      setFormBusy(false);
    }
  }

  function openCreateColumn() {
    if (!canEdit) return;
    setFormError(null);
    setEditingColumn(null);
    setNewColumnName('');
    setNewColumnDescription('');
    setColumnModal(true);
  }

  function openColumnActions(column: BoardColumn) {
    if (!canEdit) return;
    Alert.alert(column.name, 'Выберите действие с колонкой.', [
      { text: 'Отмена', style: 'cancel' },
      {
        text: 'Изменить',
        onPress: () => {
          setFormError(null);
          setEditingColumn(column);
          setNewColumnName(column.name);
          setNewColumnDescription(column.description || '');
          setColumnModal(true);
        },
      },
      {
        text: 'Удалить',
        style: 'destructive',
        onPress: () => {
          Alert.alert(
            'Удалить колонку?',
            'Колонку с карточками сервер удалить не позволит.',
            [
              { text: 'Отмена', style: 'cancel' },
              {
                text: 'Удалить',
                style: 'destructive',
                onPress: () => {
                  setFormError(null);
                  void deleteColumn(boardId, column.id)
                    .then(runtime.refresh)
                    .catch((error) => {
                      setFormError(error instanceof Error
                        ? error.message
                        : 'Не удалось удалить колонку.');
                    });
                },
              },
            ],
          );
        },
      },
    ]);
  }

  async function moveAdjacent(card:Card,direction:-1|1){
    if(!canEdit||prioritySort[card.columnId]||reorderBusy.current)return;
    try{reorderBusy.current=true;const position=getAdjacentPosition(runtime.snapshot?.cards||[],card.id,direction);if(position!==null)await runtime.moveCard(card.id,card.columnId,position);}
    catch(error){setFormError(error instanceof Error?error.message:'Не удалось изменить порядок.');}finally{reorderBusy.current=false;}
  }
  function updateDragState(next: typeof dragRef.current) {
    dragRef.current = next;
    setDragState(next);
  }

  function moveDrag(pageX: number, pageY: number) {
    if (!canEdit) return;
    const current = dragRef.current;
    if (!current || !columns.length) return;
    const targetIndex = getDropColumnIndex({
      scrollOffset: scrollOffsetRef.current,
      pointerX: pageX,
      contentInset: spacing.md,
      columnWidth,
      gap: spacing.sm,
      columnCount: columns.length,
    });
    const targetColumn = columns[targetIndex];
    if (targetColumn) {
      updateDragState({
        ...current,
        targetColumnId: targetColumn.id,
        pageX,
        pageY,
      });
    }

    const nextOffset = getEdgeScrollOffset({
      scrollOffset: scrollOffsetRef.current,
      pointerX: pageX,
      viewportWidth: width,
      columnWidth,
      gap: spacing.sm,
      columnCount: columns.length,
    });
    if (
      nextOffset !== null
      && Date.now() - lastEdgeScrollAtRef.current >= 340
    ) {
      lastEdgeScrollAtRef.current = Date.now();
      scrollOffsetRef.current = nextOffset;
      columnsScrollRef.current?.scrollTo({ x: nextOffset, animated: true });
      const nextColumn = columns[Math.round(nextOffset / columnStride)];
      if (nextColumn) {
        updateDragState({
          ...current,
          targetColumnId: nextColumn.id,
          pageX,
          pageY,
        });
      }
    }
  }

  function startDrag(card: Card, pageX: number, pageY: number) {
    if (!canEdit || prioritySort[card.columnId]) return;
    updateDragState({
      cardId: card.id,
      sourceColumnId: card.columnId,
      targetColumnId: card.columnId,
      pageX,
      pageY,
    });
  }

  async function finishDrag() {
    const current = dragRef.current;
    updateDragState(null);
    if (!canEdit || !current || prioritySort[current.targetColumnId] || current.targetColumnId === current.sourceColumnId) return;
    const latestCards = runtime.snapshot?.cards || [];
    const position = getAppendPosition(
      latestCards,
      current.targetColumnId,
      current.cardId,
    );
    try {
      await runtime.moveCard(current.cardId, current.targetColumnId, position);
    } catch (error) {
      setFormError(error instanceof Error
        ? error.message
        : 'Не удалось переместить карточку.');
    }
  }

  let syncText = 'Синхронизировано';
  let syncTone: 'neutral' | 'danger' | 'warning' | 'success' = 'success';
  if (runtime.failedCount) {
    syncText = `Требуют проверки: ${formatCountRu(runtime.failedCount, 'изменение', 'изменения', 'изменений')}`;
    syncTone = 'danger';
  } else if (runtime.flushing) {
    syncText = 'Отправляем сохранённые изменения';
    syncTone = 'neutral';
  } else if (runtime.pendingCount) {
    syncText = `Ждут подтверждения · ${formatCountRu(runtime.pendingCount, 'изменение', 'изменения', 'изменений')}`;
    syncTone = 'warning';
  } else if (runtime.relayPendingCount) {
    syncText = `Реле приняло ${formatCountRu(runtime.relayPendingCount, 'изменение', 'изменения', 'изменений')} · восстанавливаем очередь публикации`;
    syncTone = 'warning';
  } else if (!isOnline) {
    syncText = runtime.syncMode === 'roaming'
      ? 'Нет интернета · доска работает локально'
      : 'Нет связи · изменения сохраняются на устройстве';
    syncTone = 'warning';
  } else if (runtime.syncMode === 'roaming') {
    const status = runtime.recoveryNote === 'идёт проверка' ? 'checking' : runtime.recoveryStatus;
    syncText = status === 'matched' ? `Поля совпали с полученными копиями. Свежесть версии на ПК неизвестна. Комментарии, метки и оформление не сверялись. ${runtime.oldestWriterAt ? 'Самая ранняя отметка автора ' + new Date(runtime.oldestWriterAt * 1000).toLocaleString() : 'Дата копии неизвестна'}.`
      : status === 'checking' ? 'Проверяем содержимое доски'
      : status === 'different' ? 'Есть различия с полученной копией · повторим сверку'
      : 'Недостаточно данных для сверки · повторим автоматически';
    syncTone = status === 'matched' || status === 'checking' ? 'neutral' : 'warning';
  }

  if ((!runtime.hydrated || runtime.opening) && !snapshot) {
    return (
      <Screen>
        <ScreenHeader title={boardName} onBack={leaveBoard} />
        <StateView title="Открываем доску" busy
          description={runtime.hydrated ? 'Получаем первую копию. Можно вернуться к списку досок.' : undefined} />
      </Screen>
    );
  }

  if (!snapshot) {
    return (
      <Screen>
        <ScreenHeader title={boardName} onBack={leaveBoard} />
        <StateView
          title="Доска не сохранена на устройстве"
          description={isOnline
            ? runtime.lastError || 'Не удалось получить локальную или relay-копию доски.'
            : 'Подключитесь к интернету или откройте доску после первичной привязки.'}
          failed
          action={isOnline ? <Button label="Повторить" onPress={() => void runtime.refresh()} /> : undefined}
        />
      </Screen>
    );
  }

  return (
    <Screen
      contentStyle={styles.screen}
      backgroundColor={boardPalette.background}
      backgroundImage={boardPalette.imageUri}
    >
      <View style={[
        styles.boardChrome,
        { backgroundColor: boardPalette.column, borderColor: boardPalette.border },
      ]}>
        <ScreenHeader
          title={snapshot.board.name}
          subtitle={`${formatCountRu(columns.length, 'колонка', 'колонки', 'колонок')} · ${formatCountRu(displayedCards.length, 'карточка', 'карточки', 'карточек')}`}
          onBack={leaveBoard}
          palette={boardPalette}
          action={<View style={styles.tools}>
            <Button compact label="Поиск" variant="ghost" foregroundColor={boardPalette.accent}
              accessibilityLabel="Найти карточку или перейти к колонке" onPress={() => setFinder(true)} />
            <Button compact label="•••" variant="ghost" foregroundColor={boardPalette.text}
              accessibilityLabel="Действия с доской" onPress={() => setMenu(true)} />
          </View>}
        />
        <View style={styles.statusRow}>
          <Pressable onPress={() => setMenu(true)} accessibilityRole="button"
            accessibilityLabel={'Синхронизация. ' + syncText + (runtime.lastError ? '. ' + runtime.lastError : '')}
            style={styles.statusNotice}>
            <View style={[styles.dot,{backgroundColor: runtime.lastError || syncTone === 'danger' ? colors.danger
              : syncTone === 'warning' ? colors.warning : syncTone === 'success' ? colors.success : boardPalette.accent}]}/>
            <Text style={{flex:1,fontSize:12,color:boardPalette.text}} numberOfLines={2}>
              {runtime.lastError || syncText}
            </Text>
          </Pressable>
          {runtime.failedCount && canEdit ? (
            <Button label="Повторить" compact onPress={() => void runtime.retryFailed()} />
          ) : (
            <Button label="↻" compact variant="ghost" accessibilityLabel={runtime.syncMode === 'roaming' ? 'Сверить доску' : 'Обновить доску'}
              foregroundColor={boardPalette.text} disabled={!isOnline || runtime.refreshing}
              loading={runtime.refreshing} onPress={() => void runtime.refresh()}/>
          )}
        </View>
        {runtime.syncMode === 'roaming' && runtime.recoveryNote ? (
          <Text style={{fontSize:12,color:boardPalette.text}}>Входящая сверка · {runtime.recoveryNote}</Text>
        ) : null}
      </View>
      {formError && !createCardColumnId && !columnModal ? <Pressable onPress={() => setFormError(null)}>
        <InlineNotice text={formError} tone="danger"/>
      </Pressable> : null}
      <FormModal visible={finder} title="Поиск и переход" onClose={() => setFinder(false)}>
        {finder ? <BoardFinder columns={columns} groups={cardsByColumn} lists={snapshot.checklistsByCardId}
          jump={jump} open={card => {setFinder(false); setSelectedCardId(card.id);}}/> : null}
      </FormModal>
      <FormModal visible={menu} title="Доска" onClose={() => setMenu(false)}>
        <InlineNotice text={syncText} tone={syncTone}/>
        {runtime.lastError ? <InlineNotice text={runtime.lastError} tone={isOnline ? 'danger' : 'warning'}/> : null}
        {runtime.syncMode === 'roaming' && runtime.pendingCount > 0 ?
          <Text style={{color:colors.muted}}>Подтверждения реле относятся к отправке. Другие устройства уже могут видеть правку.</Text> : null}
        {runtime.syncMode === 'roaming' ? <>
          <Button label="Сверить доску" disabled={!isOnline} onPress={() => {setMenu(false); void runtime.refresh();}}/>
          <Text style={{color:colors.muted}}>Проверим копии авторов и историю, повторим отправку ожидающих правок. Публикацию с ПК это не запускает.</Text>
        </> : null}
        <Button label="История" onPress={() => {
          setMenu(false);
          navigation.navigate('Activity', {boardId, boardName:snapshot.board.name});
        }}/>
        <Button label={showArchived ? 'Скрыть архив' : 'Показать архив'}
          onPress={() => {setShowArchived(value => !value); setMenu(false);}}/>
        <Button label={'Скрытые здесь · ' + runtime.locallyHiddenCards.length}
          onPress={() => {setMenu(false); setShowLocallyHidden(true);}}/>
        {canEdit ? <>
          <Button label="Оформление" onPress={() => {
            setMenu(false); setAppearanceError(null); setAppearanceModal(true);
          }}/>
          <Button label="Добавить колонку" disabled={!isOnline} onPress={() => {setMenu(false); openCreateColumn();}}/>
          <Button label={reorder ? 'Убрать стрелки порядка' : 'Показать стрелки порядка'}
            onPress={() => {setReorder(value => !value); setMenu(false);}}/>
          <Text style={{color:colors.muted}}>Тяните за ≡ к соседней колонке. ★ меняет только порядок просмотра. Для ручного переноса выключите сортировку.</Text>
        </> : <Text style={{color:colors.muted}}>Только чтение · гостевой доступ</Text>}
      </FormModal>

      {unmapped.length ? <View style={{maxHeight:150,paddingHorizontal:12}}>
        <Text style={{color:boardPalette.text}}>Ждут загрузки колонок · {unmapped.length}</Text>
        <ScrollView nestedScrollEnabled>
          {unmapped.map(card=><Pressable key={card.id} accessibilityRole="button"
            style={{paddingVertical:8}} onPress={()=>setSelectedCardId(card.id)}>
            <Text style={{color:boardPalette.text}}>{card.title}</Text>
          </Pressable>)}
        </ScrollView>
      </View> : null}
      {!columns.length ? (
        <StateView
          title="На доске нет колонок"
          description={canEdit
            ? (isOnline ? 'Добавьте первую колонку.' : 'Создать колонку можно после подключения.')
            : 'Гостевой доступ: доска открыта только для чтения.'}
          action={isOnline && canEdit
            ? <Button label="Добавить колонку" variant="primary" onPress={openCreateColumn} />
            : undefined}
        />
      ) : (
        <ScrollView
          ref={columnsScrollRef}
          horizontal
          keyboardShouldPersistTaps="handled"
          scrollEnabled={!dragState}
          showsHorizontalScrollIndicator={false}
          snapToInterval={columnWidth + spacing.sm}
          decelerationRate="fast"
          scrollEventThrottle={16}
          onScroll={(event) => {
            scrollOffsetRef.current = event.nativeEvent.contentOffset.x;
          }}
          contentContainerStyle={styles.columns}
          style={styles.columnsViewport}
        >
          {columns.map((column) => {
            const cards = cardsByColumn.get(column.id) || [];
            const isDropTarget = dragState?.targetColumnId === column.id;
            return (
              <View
                key={column.id}
                style={[
                  styles.column,
                  {
                    width: columnWidth,
                    backgroundColor: boardPalette.column,
                    borderColor: isDropTarget ? boardPalette.accent : boardPalette.border,
                    borderWidth: isDropTarget ? 2 : 1,
                  },
                ]}
              >
                <View style={styles.columnHeader}>
                  <Text style={[styles.columnTitle, { color: boardPalette.text }]} numberOfLines={1}>
                    {column.name}
                  </Text>
                  <Text style={[styles.columnCount, { color: boardPalette.muted }]}>{cards.length}</Text>
                  <Pressable accessibilityRole="button" accessibilityState={{selected:!!prioritySort[column.id]}}
                    accessibilityLabel={prioritySort[column.id] ? 'Вернуть ручной порядок' : 'По приоритету'}
                    onPress={() => {
                      updateDragState(null);
                      setPrioritySort(current => ({...current, [column.id]:!current[column.id]}));
                    }} style={styles.columnMenu}>
                    <Text style={{fontSize:20,color:prioritySort[column.id] ? boardPalette.accent : boardPalette.muted}}>
                      {prioritySort[column.id] ? '★' : '☆'}
                    </Text>
                  </Pressable>
                  {canEdit ? <Pressable accessibilityRole="button" accessibilityLabel={'Добавить карточку · ' + column.name}
                    disabled={formBusy} style={styles.columnMenu} onPress={() => toggleComposer(column.id)}>
                    <Text style={{fontSize:24,color:boardPalette.accent}}>
                      {quick && createCardColumnId === column.id ? '×' : '+'}
                    </Text>
                  </Pressable> : null}
                  {canEdit ? <Pressable
                    onPress={() => openColumnActions(column)}
                    accessibilityRole="button"
                    accessibilityLabel={`Действия с колонкой ${column.name}`}
                    style={({ pressed }) => [
                      styles.columnMenu,
                      {
                        backgroundColor: boardPalette.card,
                        opacity: pressed ? 0.65 : 1,
                      },
                    ]}
                  >
                    <Text style={[styles.columnMenuText, { color: boardPalette.muted }]}>•••</Text>
                  </Pressable> : null}
                </View>
                <ScrollView
                  ref={view => {
                    if (view) cardLists.current.set(column.id, view);
                    else cardLists.current.delete(column.id);
                  }}
                  style={styles.cardList}
                  contentContainerStyle={styles.cardListContent}
                  nestedScrollEnabled keyboardShouldPersistTaps="handled"
                  showsVerticalScrollIndicator={false}
                >
                  {canEdit && quick && createCardColumnId === column.id ? <View style={{gap:6}}>
                    <Field label="Новая карточка" value={newCardTitle} autoFocus editable={!formBusy}
                      returnKeyType="done" onSubmitEditing={() => void submitCard()} onChangeText={setNewCardTitle}/>
                    {formError ? <InlineNotice text={formError} tone="danger" /> : null}
                    <View style={styles.tools}>
                      <Button compact label="Создать" variant="primary" disabled={!newCardTitle.trim()}
                        loading={formBusy} onPress={() => void submitCard()}/>
                      <Button compact label="Подробнее" variant="ghost" disabled={formBusy} onPress={() => setQuick(false)}/>
                    </View>
                  </View> : null}
                  {cards.map((card,index) => (
                    <CardPreview
                      key={card.id}
                      card={card}
                      appearance={appearance}
                      palette={boardPalette}
                      operationState={runtime.cardOperationState(card.id)}
                      draggable={canEdit && !card.isArchived && !prioritySort[column.id]}
                      onMoveUp={reorder && canEdit && !showArchived && !prioritySort[column.id] && index > 0
                        ? () => void moveAdjacent(card,-1) : undefined}
                      onMoveDown={reorder && canEdit && !showArchived && !prioritySort[column.id] && index < cards.length - 1
                        ? () => void moveAdjacent(card,1) : undefined}
                      onPress={() => setSelectedCardId(card.id)}
                      onDragStart={(pageX, pageY) => startDrag(card, pageX, pageY)}
                      onDragMove={moveDrag}
                      onDragEnd={() => void finishDrag()}
                      onDragCancel={() => updateDragState(null)}
                    />
                  ))}
                  {!cards.length ? (
                    <Text style={[styles.emptyColumn, { color: boardPalette.muted }]}>
                      Карточек пока нет
                    </Text>
                  ) : null}
                </ScrollView>
              </View>
            );
          })}

          {canEdit ? <View
            style={[
              styles.addColumn,
              {
                width: columnWidth,
                borderColor: boardPalette.border,
                backgroundColor: boardPalette.column,
              },
            ]}
          >
            <Text style={[styles.addColumnTitle, { color: boardPalette.text }]}>Следующая колонка</Text>
            <Text style={[styles.addColumnText, { color: boardPalette.muted }]}>
              В этой версии колонки создаются через локальный узел; карточки уже
              синхронизируются независимо через зашифрованный журнал.
            </Text>
            <Button
              label="Добавить колонку"
              variant="primary"
              disabled={!isOnline}
              onPress={openCreateColumn}
            />
          </View> : null}
        </ScrollView>
      )}

      <FormModal
        visible={showLocallyHidden}
        title="Скрытые только здесь"
        onClose={() => setShowLocallyHidden(false)}
      >
        <InlineNotice
          text="Эти карточки остаются на других устройствах. Локальное скрытие не создаёт Nostr-событие."
          tone="neutral"
        />
        {runtime.locallyHiddenCards.map((card) => (
          <View key={card.id} style={styles.hiddenCardRow}>
            <Text style={[styles.hiddenCardTitle, { color: colors.text }]} numberOfLines={2}>
              {card.title}
            </Text>
            <Button
              label="Вернуть"
              compact
              variant="ghost"
              onPress={() => void runtime.restoreCardLocally(card.id)}
            />
          </View>
        ))}
        {!runtime.locallyHiddenCards.length ? (
          <Text style={[styles.emptyColumn, { color: colors.muted }]}>Скрытых карточек нет</Text>
        ) : null}
      </FormModal>

      <FormModal
        visible={!quick && Boolean(createCardColumnId)}
        title={columns.find(col => col.id === createCardColumnId)?.name || 'Новая карточка'}
        onClose={() => {
          if (!formBusy) {setCreateCardColumnId(null); setNewCardTitle(''); setNewCardDescription(''); setFormError(null);}
        }}
      >
        <Field
          label="Название"
          value={newCardTitle}
          onChangeText={setNewCardTitle}
          autoFocus
          placeholder="Что нужно сделать"
        />
        <Field
          label="Описание"
          value={newCardDescription}
          onChangeText={setNewCardDescription}
          multiline
          placeholder="Необязательно"
        />
        {formError ? <InlineNotice text={formError} tone="danger" /> : null}
        <Button
          label={isOnline ? 'Создать' : 'Сохранить на устройстве'}
          variant="primary"
          loading={formBusy}
          disabled={!newCardTitle.trim()}
          onPress={() => void submitCard()}
        />
      </FormModal>

      <FormModal
        visible={columnModal}
        title={editingColumn ? 'Изменить колонку' : 'Новая колонка'}
        onClose={() => {
          if (!formBusy) {
            setColumnModal(false);
            setEditingColumn(null);
          }
        }}
      >
        <Field
          label="Название"
          value={newColumnName}
          onChangeText={setNewColumnName}
          autoFocus
          placeholder="В работе"
        />
        <Field
          label="Описание"
          value={newColumnDescription}
          onChangeText={setNewColumnDescription}
          multiline
          placeholder="Необязательно"
        />
        {formError ? <InlineNotice text={formError} tone="danger" /> : null}
        <Button
          label={editingColumn ? 'Сохранить' : 'Создать'}
          variant="primary"
          loading={formBusy}
          disabled={!newColumnName.trim() || !isOnline}
          onPress={() => void submitColumn()}
        />
      </FormModal>

      <BoardAppearanceModal
        visible={appearanceModal}
        appearance={appearance}
        online={isOnline}
        saving={appearanceBusy}
        error={appearanceError}
        onClose={() => {
          // Saving is local-first: closing never waits for it.
          setAppearanceModal(false);
        }}
        onSave={saveAppearance}
      />

      <ColorOverrideProvider colors={boardModalColors}>
        <CardDetailsModal
          key={JSON.stringify([draftOwner?.id, workspaceId, boardId, accessEpoch, selectedCard?.id])}
          drafts={commentDrafts}
          card={selectedCard}
          columns={columns}
          runtime={runtime}
          readOnly={!canEdit}
          onClose={() => setSelectedCardId(null)}
        />
      </ColorOverrideProvider>

      {dragState ? (
        <View
          pointerEvents="none"
          style={[
            styles.dragOverlay,
            {
              left: Math.min(Math.max(dragState.pageX - 88, spacing.sm), width - 184),
              top: Math.min(Math.max(dragState.pageY - 118, 88), height - 120),
              backgroundColor: colors.accent,
            },
          ]}
        >
          <Text style={[styles.dragOverlayText, { color: colors.onAccent }]}>
            {columns.find((column) => column.id === dragState.targetColumnId)?.name
              || 'Перемещение'}
          </Text>
        </View>
      ) : null}
    </Screen>
  );
}

const styles = StyleSheet.create({
  screen: {
    gap: spacing.sm, paddingHorizontal: spacing.md, paddingTop: spacing.xs,
    paddingBottom: spacing.sm,
  },
  statusRow: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacing.sm,
  },
  boardChrome: {
    paddingHorizontal: spacing.sm,
    paddingTop: spacing.xs,
    borderWidth: 1,
    borderRadius: radius.md,
  },
  statusNotice: {flex:1, minHeight:42, flexDirection:'row', gap:8, alignItems:'center'},
  dot: {width:8, height:8, borderRadius:4},
  tools: {flexDirection:'row', alignItems:'center'},
  hiddenCardRow: {
    minHeight: 48,
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacing.sm,
  },
  hiddenCardTitle: {
    flex: 1,
    fontSize: 14,
    fontWeight: '700',
  },
  columnsViewport: {
    flex: 1,
    marginHorizontal: -spacing.md,
  },
  columns: {
    paddingHorizontal: spacing.md,
    paddingBottom: spacing.sm,
    gap: spacing.sm,
  },
  column: {
    flex: 1,
    borderWidth: 1,
    borderRadius: radius.md,
    padding: spacing.sm,
  },
  columnHeader: {
    minHeight: 40,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 2,
    paddingLeft: spacing.xs,
  },
  columnTitle: {
    flex: 1,
    fontSize: 16,
    fontWeight: '800',
  },
  columnCount: {
    fontSize: 13,
    fontWeight: '700',
  },
  columnMenu: {
    minWidth: 42,
    minHeight: 44,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: radius.sm,
  },
  columnMenuText: {
    fontSize: 13,
    fontWeight: '800',
    letterSpacing: -1,
  },
  cardList: {
    flex: 1,
  },
  cardListContent: {
    gap: spacing.sm,
    paddingVertical: spacing.xs,
  },
  card: {
    borderWidth: 1,
    borderRadius: radius.sm,
    padding: spacing.sm,
    gap: spacing.xs,
  },
  cardHeader: {
    flexDirection: 'row',
    alignItems: 'flex-start',
    gap: spacing.xs,
  },
  cardOpenArea: {
    flex: 1,
    minHeight: 32,
    justifyContent: 'center',
  },
  cardBody: {
    gap: spacing.xs,
  },
  dragHandle: {
    width: 40,
    height: 40,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: radius.sm,
  },
  dragHandleText: {
    fontSize: 24,
    lineHeight: 25,
    fontWeight: '800',
  },
  cardTitle: {
    fontSize: 15,
    lineHeight: 20,
    fontWeight: '700',
  },
  cardDescription: {
    fontSize: 13,
    lineHeight: 18,
  },
  cardMeta: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    gap: spacing.sm,
  },
  cardProgress: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: spacing.sm,
  },
  cardProgressTrack: {
    flex: 1,
    height: 5,
    overflow: 'hidden',
    borderRadius: 999,
  },
  cardProgressFill: {
    height: '100%',
    borderRadius: 999,
  },
  cardProgressText: {
    minWidth: 30,
    textAlign: 'right',
    fontSize: 11,
    fontWeight: '700',
  },
  metaText: {
    fontSize: 11,
    fontWeight: '700',
  },
  emptyColumn: {
    paddingVertical: spacing.lg,
    textAlign: 'center',
    fontSize: 13,
  },
  addColumn: {
    flex: 1,
    justifyContent: 'center',
    gap: spacing.sm,
    borderWidth: 1,
    borderStyle: 'dashed',
    borderRadius: radius.md,
    padding: spacing.lg,
  },
  addColumnTitle: {
    fontSize: 18,
    fontWeight: '800',
  },
  addColumnText: {
    fontSize: 13,
    lineHeight: 19,
  },
  dragOverlay: {
    position: 'absolute',
    zIndex: 50,
    width: 176,
    minHeight: 42,
    alignItems: 'center',
    justifyContent: 'center',
    borderRadius: radius.sm,
    paddingHorizontal: spacing.sm,
    paddingVertical: spacing.xs,
    elevation: 10,
  },
  dragOverlayText: {
    textAlign: 'center',
    fontSize: 13,
    fontWeight: '800',
  },
});
