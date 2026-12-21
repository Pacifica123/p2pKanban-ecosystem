import {useState} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, TextInput, View} from 'react-native';
import {useAppColors, radius, spacing} from '../../app/theme';
import {Button, FormModal} from './primitives';

export function SectionTabs<T extends string>({items, value, select}: {
  items: readonly (readonly [T, string])[];
  value: T;
  select: (id: T) => void;
}) {
  const c = useAppColors();
  return <ScrollView horizontal showsHorizontalScrollIndicator={false} keyboardShouldPersistTaps="handled"
    style={{flexGrow:0, flexShrink:0}} contentContainerStyle={styles.tabs}>
    {items.map(([id,label]) => <Pressable key={id} accessibilityRole="tab"
      accessibilityState={{selected:id === value}} onPress={() => select(id)}
      style={({pressed}) => [styles.tab, {
        borderBottomColor:id === value ? c.accentText : 'transparent',
        backgroundColor:pressed ? c.accentSoft : 'transparent',
      }]}>
      <Text style={{fontWeight:'700', color:id === value ? c.accentText : c.muted}}>{label}</Text>
    </Pressable>)}
  </ScrollView>;
}

export function SearchBox({value, change, hint}: {
  value:string; change:(value:string)=>void; hint:string;
}) {
  const c = useAppColors();
  return <View style={[styles.search,{backgroundColor:c.surfaceMuted,borderColor:c.border}]}>
    <TextInput value={value} onChangeText={change} placeholder={hint} placeholderTextColor={c.muted}
      accessibilityLabel={hint} returnKeyType="search" autoCapitalize="none" autoCorrect={false}
      style={[styles.input,{color:c.text}]}/>
    {value ? <Button compact variant="ghost" label="×" accessibilityLabel="Очистить поиск"
      onPress={() => change('')}/> : null}
  </View>;
}

type Entry = {id:string; name:string; description?:string | null; isArchived:boolean};
type Menu = {title:string; actions:{text:string; onPress:()=>void; style?:string}[]};

export function Catalog<T extends Entry>({items,hint,detail,open,actions}: {
  items:T[]; hint:string; detail:(item:T)=>string; open:(item:T)=>void;
  actions:(item:T)=>Menu | undefined;
}) {
  const c = useAppColors();
  const [query,setQuery] = useState('');
  const [selected,setSelected] = useState<string>();
  const current = items.find(row=>row.id === selected);
  const menu = current && actions(current);
  const key = query.trim().toLowerCase();
  const rows = key ? items.filter(row =>
    [row.name,row.description].some(value=>value?.toLowerCase().includes(key))) : items;
  return <>
    {items.length > 1 || query ? <SearchBox value={query} change={setQuery} hint={hint}/> : null}
    {!rows.length && key ? <Text style={{color:c.muted}}>Совпадений нет</Text> : null}
    <View style={{gap:spacing.xs}}>
      {rows.map(item => {
        const edit = actions(item) ? () => setSelected(item.id) : undefined;
        return <View key={item.id} style={[styles.row,{borderColor:c.border,backgroundColor:c.surface}]}>
          <Pressable accessibilityRole="button" onPress={()=>open(item)} onLongPress={edit}
            style={({pressed})=>[styles.entry,{backgroundColor:pressed ? c.accentSoft : c.surface}]}>
            <View style={[styles.mark,{backgroundColor:c.accentSoft}]}>
              <Text style={[styles.title,{color:c.accentText}]}>{Array.from(item.name.trim())[0]?.toUpperCase()}</Text>
            </View>
            <View style={{flex:1,gap:3}}>
              <Text style={[styles.title,{color:c.text}]} numberOfLines={2}>{item.name}</Text>
              {item.description ? <Text style={{color:c.muted}} numberOfLines={1}>{item.description}</Text> : null}
              <Text style={{fontSize:12,color:c.muted}}>{detail(item)}{item.isArchived ? ' · В архиве' : ''}</Text>
            </View>
          </Pressable>
          {edit ? <Pressable accessibilityRole="button" accessibilityLabel={'Действия · '+item.name}
            style={({pressed})=>[styles.more,{backgroundColor:pressed ? c.accentSoft : c.surface}]} onPress={edit}>
            <Text style={{color:c.muted}}>•••</Text>
          </Pressable> : null}
        </View>;
      })}
    </View>
    <FormModal visible={Boolean(menu)} title={menu?.title ?? ''} onClose={()=>setSelected(undefined)}>
      {menu?.actions.map(action => <Button key={action.text} label={action.text}
        variant={action.style === 'destructive' ? 'danger' : 'secondary'}
        onPress={()=>{setSelected(undefined); action.onPress();}}/>)}
    </FormModal>
  </>;
}

const styles = StyleSheet.create({
  row:{flexDirection:'row',alignItems:'center',borderWidth:1,borderRadius:radius.md,overflow:'hidden'},
  entry:{flex:1,flexDirection:'row',alignItems:'center',padding:12,gap:12},
  mark:{width:36,height:36,borderRadius:radius.sm,alignItems:'center',justifyContent:'center'},
  title:{fontWeight:'700',fontSize:16},
  more:{minWidth:48,minHeight:48,alignItems:'center',justifyContent:'center'},
  search:{flexDirection:'row',alignItems:'center',borderWidth:1,borderRadius:radius.sm},
  input:{flex:1,minHeight:44,fontSize:15,paddingHorizontal:12},
  tabs:{paddingHorizontal:spacing.sm,gap:spacing.xs},
  tab:{minHeight:44,justifyContent:'center',paddingHorizontal:spacing.sm,borderBottomWidth:2},
});
