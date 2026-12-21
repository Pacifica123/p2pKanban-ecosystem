import {useDeferredValue, useState} from 'react';
import {Pressable, Text, View} from 'react-native';
import type {BoardColumn, Card, Checklist} from '../../shared/types/api';
import {useAppColors} from '../../app/theme';
import {Button, SectionTitle} from '../../shared/ui/primitives';
import {SearchBox} from '../../shared/ui/Navigation';

export function matchCard(card: Card, lists: Checklist[], query: string) {
  const part = query.trim().toLowerCase();
  if (!part || card.title.toLowerCase().includes(part)) return card.title;
  if (card.description?.toLowerCase().includes(part)) return card.description;
  for (const list of lists) {
    if (list.title.toLowerCase().includes(part)) return list.title;
    const item = list.items.find(row => row.title.toLowerCase().includes(part));
    if (item) return item.title;
  }
  return null;
}

// Search only while open. Do not remove columns or change drag coordinates.
export function BoardFinder({columns, groups, lists, jump, open}: {
  columns: BoardColumn[]; groups: ReadonlyMap<string, Card[]>; lists: Record<string, Checklist[]>;
  jump: (index: number) => void; open: (card: Card) => void;
}) {
  const c = useAppColors();
  const [query, change] = useState('');
  const [limit, setLimit] = useState(30);
  const key = useDeferredValue(query.trim().toLowerCase());
  let matches = 0;
  return <>
    <SearchBox hint="Колонка, карточка или пункт" value={query} change={text => {change(text); setLimit(30);}}/>
    {!key ? <SectionTitle title="Перейти к колонке" detail={String(columns.length)}/> : null}
    {columns.map((column, index) => {
      const cards = groups.get(column.id) ?? [];
      const hits = [];
      if (key) for (const card of cards) {
        const match = matchCard(card, lists[card.id] ?? [], key);
        if (match === null) continue;
        if (++matches <= limit) hits.push({card, match});
      }
      if (!hits.length && !column.name.toLowerCase().includes(key)) return null;
      return <View key={column.id}>
        <Pressable onPress={() => jump(index)} accessibilityRole="button"
          accessibilityLabel={'К колонке ' + column.name}
          style={({pressed}) => ({flexDirection:'row', minHeight:46, paddingHorizontal:10, alignItems:'center',
            borderRadius:7, backgroundColor:pressed ? c.accentSoft : c.surfaceMuted})}>
          <Text style={{flex:1,color:c.text,fontWeight:'700'}}>{column.name}</Text>
          <Text style={{color:c.muted}}>{cards.length}  ›</Text>
        </Pressable>
        {hits.map(({card, match}) => <Pressable key={card.id} accessibilityRole="button"
          onPress={() => open(card)} style={({pressed}) => ({minHeight:46,padding:10,justifyContent:'center',
            backgroundColor:pressed ? c.accentSoft : 'transparent'})}>
          <Text style={{color:c.text}}>{card.title}</Text>
          {match !== card.title ? <Text style={{color:c.muted}} numberOfLines={2}>{match}</Text> : null}
        </Pressable>)}
      </View>;
    })}
    {key && !matches && !columns.some(col => col.name.toLowerCase().includes(key))
      ? <Text style={{color:c.muted}}>На доске совпадений нет</Text> : null}
    {matches > limit ? <Button label={'Показать ещё · ' + (matches - limit)}
      onPress={() => setLimit(limit + 30)} /> : null}
  </>;
}
