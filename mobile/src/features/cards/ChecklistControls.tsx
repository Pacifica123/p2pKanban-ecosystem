import { useState } from 'react';
import { Pressable, StyleSheet, Text, View } from 'react-native';
import { spacing, useAppColors } from '../../app/theme';
import { Field } from '../../shared/ui/primitives';

/** Actions can move to a new line rather than consume all the title width. */
export function ChecklistActions({ entity, onEdit, onDelete }: {
  entity: 'чек-лист' | 'пункт';
  onEdit: () => void;
  onDelete: () => void;
}) {
  const colors = useAppColors();
  return (
    <View style={styles.actions}>
      <Pressable accessibilityRole="button" accessibilityLabel={`Изменить ${entity}`}
        onPress={onEdit} style={({ pressed }) => [styles.action, { opacity: pressed ? 0.65 : 1 }]}>
        <Text style={[styles.actionText, { color: colors.muted }]}>✎</Text>
      </Pressable>
      <Pressable accessibilityRole="button" accessibilityLabel={`Удалить ${entity}`}
        onPress={onDelete} style={({ pressed }) => [styles.action, { opacity: pressed ? 0.65 : 1 }]}>
        <Text style={[styles.actionText, { color: colors.danger }]}>×</Text>
      </Pressable>
    </View>
  );
}

export function ChecklistHeading({ title, onEdit, onDelete }: {
  title: string;
  onEdit?: () => void;
  onDelete?: () => void;
}) {
  const colors = useAppColors();
  return (
    <View style={styles.row}>
      <Text accessibilityRole="header" textBreakStrategy="simple"
        style={[styles.title, { color: colors.text }]}>{title}</Text>
      {onEdit && onDelete ? <ChecklistActions entity="чек-лист" onEdit={onEdit} onDelete={onDelete} /> : null}
    </View>
  );
}

export function ChecklistItemRow({ title, isDone, readOnly, busy, onToggle, onEdit, onDelete }: {
  title: string;
  isDone: boolean;
  readOnly: boolean;
  busy: boolean;
  onToggle: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const colors = useAppColors();
  return (
    <View style={styles.row}>
      <Pressable
        accessibilityRole="checkbox"
        accessibilityLabel={title}
        accessibilityState={{ checked: isDone, disabled: readOnly || busy, busy }}
        disabled={readOnly || busy}
        onPress={onToggle}
        style={({ pressed }) => [styles.item, { opacity: pressed || busy ? 0.58 : 1 }]}
      >
        <View style={[styles.checkbox, {
          backgroundColor: isDone ? colors.accent : 'transparent',
          borderColor: isDone ? colors.accent : colors.border,
        }]}>
          {isDone ? <Text maxFontSizeMultiplier={1.3} style={[styles.checkboxMark, { color: colors.onAccent }]}>✓</Text> : null}
        </View>
        <Text textBreakStrategy="simple" style={[styles.itemText, {
          color: isDone ? colors.muted : colors.text,
          textDecorationLine: isDone ? 'line-through' : 'none',
        }]}>{title}</Text>
      </Pressable>
      {!readOnly ? <ChecklistActions entity="пункт" onEdit={onEdit} onDelete={onDelete} /> : null}
    </View>
  );
}

/** Native multiline layout wraps without altering the stored string. Content size
 * includes the native text padding; allow two extra dp for the field border.
 * No maximum height: the existing FormModal ScrollView owns vertical scrolling. */
export function ChecklistTextField({ label, value, onChangeText, placeholder }: {
  label: string;
  value: string;
  onChangeText: (value: string) => void;
  placeholder?: string;
}) {
  const [height, setHeight] = useState<number>();
  return (
    <Field
      label={label}
      accessibilityLabel={label}
      value={value}
      onChangeText={onChangeText}
      placeholder={placeholder}
      multiline
      textBreakStrategy="simple"
      scrollEnabled={false}
      onContentSizeChange={({ nativeEvent: { contentSize } }) => {
        if (Number.isFinite(contentSize.height) && contentSize.height > 0) {
          setHeight(Math.ceil(contentSize.height) + 2);
        }
      }}
      style={[styles.input, height === undefined ? undefined : { height }]}
    />
  );
}

const styles = StyleSheet.create({
  row: {
    flexDirection: 'row',
    flexWrap: 'wrap',
    alignItems: 'flex-start',
    columnGap: spacing.xs,
  },
  title: {
    flexBasis: 176,
    flexGrow: 1,
    flexShrink: 1,
    minWidth: 0,
    fontSize: 17,
    fontWeight: '800',
    paddingVertical: spacing.sm,
  },
  item: {
    flexBasis: 176,
    flexGrow: 1,
    flexShrink: 1,
    minWidth: 0,
    minHeight: 48,
    flexDirection: 'row',
    alignItems: 'flex-start',
    gap: spacing.sm,
    paddingVertical: spacing.sm,
  },
  checkbox: {
    width: 22,
    height: 22,
    flexShrink: 0,
    alignItems: 'center',
    justifyContent: 'center',
    borderWidth: 1,
    borderRadius: 6,
    marginTop: 1,
  },
  checkboxMark: { fontSize: 14, fontWeight: '900' },
  itemText: {
    flexBasis: 0,
    flexGrow: 1,
    flexShrink: 1,
    minWidth: 0,
    fontSize: 14,
  },
  actions: {
    flexDirection: 'row',
    flexShrink: 0,
    marginLeft: 'auto',
  },
  action: {
    minWidth: 44,
    minHeight: 48,
    alignItems: 'center',
    justifyContent: 'center',
    paddingHorizontal: 4,
  },
  actionText: { fontSize: 17, fontWeight: '800' },
  input: { minHeight: 48, textAlignVertical: 'top' },
});
