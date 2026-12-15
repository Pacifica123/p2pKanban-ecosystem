import React from 'react';
import { StyleSheet, Text, View } from 'react-native';
import { Field } from '../../shared/ui/primitives';
import { ChecklistHeading, ChecklistItemRow, ChecklistTextField } from './ChecklistControls';

// Test real checklist components and their event/prop contract. Native Yoga and
// Android text layout still need a device; renderer tests do not claim geometry.
const { act, create } = require('react-test-renderer');
// React Native 0.86 memoizes Pressable; the renderer reports its inner node.
// Match its public accessibility and event props before native View resolves style.
const findActions = (root: any) => root.findAll(({ props }: any) =>
  (props.accessibilityRole === 'checkbox' || props.accessibilityRole === 'button') &&
  typeof props.onPress === 'function' && typeof props.style === 'function',
);
jest.mock('../../shared/ui/primitives', () => ({ Field: () => null }));
jest.mock('../../app/theme', () => ({
  spacing: { xs: 6, sm: 10 },
  useAppColors: () => ({
    text: '#fcfcfc', muted: '#a1a9b1', danger: '#f08b95', accent: '#2574a9',
    onAccent: '#ffffff', border: '#3a3f44',
  }),
}));

const samples = [
  'Длинный русский пункт чек-листа '.repeat(12),
  'A long English checklist item '.repeat(12),
  'непрерывно'.repeat(50),
  'Unbroken0123456789'.repeat(30),
  'first line\nвторая строка\nthird line',
];

describe('checklist controls', () => {
  let renderer: any;
  afterEach(async () => {
    if (renderer) await act(async () => renderer.unmount());
    renderer = undefined;
  });

  it.each(samples)('keeps the complete title and separate accessible actions: %s', async (title) => {
    const onToggle = jest.fn(), onEdit = jest.fn(), onDelete = jest.fn();
    await act(async () => {
      renderer = create(<ChecklistItemRow title={title} isDone={false} readOnly={false} busy={false}
        onToggle={onToggle} onEdit={onEdit} onDelete={onDelete} />);
    });
    const row = renderer.root.findAllByType(View)[0];
    expect(StyleSheet.flatten(row.props.style).flexWrap).toBe('wrap');
    const itemText = renderer.root.findAllByType(Text).find((node: any) => node.props.children === title);
    expect(itemText.props.numberOfLines).toBeUndefined();
    expect(itemText.props.textBreakStrategy).toBe('simple');
    expect(StyleSheet.flatten(itemText.props.style)).toMatchObject({ minWidth: 0, flexShrink: 1 });
    const buttons = findActions(renderer.root);
    expect(buttons).toHaveLength(3);
    const [toggle, edit, remove] = buttons;
    expect(toggle.props.accessibilityLabel).toBe(title);
    expect(toggle.props.accessibilityState.checked).toBe(false);
    expect(toggle.props.disabled).toBe(false);
    expect(edit.props.accessibilityLabel).toBe('Изменить пункт');
    expect(remove.props.accessibilityLabel).toBe('Удалить пункт');
    expect(StyleSheet.flatten(edit.props.style({ pressed: false }))).toMatchObject({ minWidth: 44, minHeight: 48 });
    toggle.props.onPress(); edit.props.onPress(); remove.props.onPress();
    expect(onToggle).toHaveBeenCalledTimes(1);
    expect(onEdit).toHaveBeenCalledTimes(1);
    expect(onDelete).toHaveBeenCalledTimes(1);
  });

  it('read-only keeps the full completed title, but no edit or delete controls', async () => {
    await act(async () => {
      renderer = create(<ChecklistItemRow title={samples[0]!} isDone readOnly busy={false}
        onToggle={jest.fn()} onEdit={jest.fn()} onDelete={jest.fn()} />);
    });
    const [toggle] = findActions(renderer.root);
    expect(findActions(renderer.root)).toHaveLength(1);
    expect(toggle.props.disabled).toBe(true);
    expect(toggle.props.accessibilityState).toMatchObject({ checked: true, disabled: true });
    expect(toggle.props.accessibilityLabel).toBe(samples[0]);
  });

  it('a long checklist heading has no line limit and the actions are omitted for a guest', async () => {
    await act(async () => { renderer = create(<ChecklistHeading title={samples[1]!} />); });
    const heading = renderer.root.findByType(Text);
    expect(heading.props.children).toBe(samples[1]);
    expect(heading.props.numberOfLines).toBeUndefined();
    expect(findActions(renderer.root)).toHaveLength(0);
  });

  it('multiline field forwards the original text, grows and shrinks with native content', async () => {
    const onChangeText = jest.fn();
    await act(async () => {
      renderer = create(<ChecklistTextField label="Текст пункта" value={samples[4]!} onChangeText={onChangeText} />);
    });
    const field = () => renderer.root.findByType(Field);
    expect(field().props).toMatchObject({ multiline: true, scrollEnabled: false, value: samples[4], accessibilityLabel: 'Текст пункта' });
    field().props.onChangeText(samples[2]);
    expect(onChangeText).toHaveBeenCalledWith(samples[2]);
    const measure = async (height: number) => {
      await act(async () => field().props.onContentSizeChange({ nativeEvent: { contentSize: { width: 140, height } } }));
    };
    await measure(197.2);
    expect(StyleSheet.flatten(field().props.style)).toMatchObject({ height: 200, minHeight: 48 });
    await measure(28);
    expect(StyleSheet.flatten(field().props.style)).toMatchObject({ height: 30, minHeight: 48 });
    await measure(NaN);
    expect(StyleSheet.flatten(field().props.style).height).toBe(30);
  });
});
