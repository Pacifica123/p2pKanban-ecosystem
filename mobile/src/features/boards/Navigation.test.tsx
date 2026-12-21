import React from 'react';
import {TextInput,ScrollView} from 'react-native';
import {BoardFinder, matchCard} from './BoardFinder';
import {Catalog, SectionTabs} from '../../shared/ui/Navigation';
import type {Card, Checklist, BoardColumn} from '../../shared/types/api';
jest.mock('../../app/theme',()=>({radius:{},spacing:{},useAppColors:()=>({})}));
jest.mock('../../shared/ui/primitives',()=>({
  Button:()=>null, SectionTitle:()=>null,
  FormModal:({visible,children}:any)=>visible ? children : null,
}));
const {act,create}=require('react-test-renderer');
const card = {id:'a', title:'Бета', description:'Текст'} as Card;
const lists = [{title:'План', items:[{title:'Пункт'}]}] as Checklist[];
test('finder includes cached checklist data without editing cards',()=>{
  Object.freeze(card);
  for(const key of ['бета','тЕКст','план','  ПУНКТ ']) expect(matchCard(card,lists,key)).toBeTruthy();
  expect(matchCard(card, [],'пункт')).toBeNull();
});
test('jump uses the original column index after search',async()=>{
  const jump=jest.fn(), open=jest.fn();
  const columns=[{id:'one',name:'Первая'},{id:'two',name:'Вторая'}] as BoardColumn[];
  let screen:any;
  await act(async()=>{screen=create(<BoardFinder columns={columns} groups={new Map([['two',[card]]])}
    lists={{a:lists}} jump={jump} open={open}/>);});
  await act(async()=>screen.root.findByType(TextInput).props.onChangeText('пункт'));
  expect(screen.root.findAllByProps({accessibilityLabel:'К колонке Первая'})).toHaveLength(0);
  screen.root.findByProps({accessibilityLabel:'К колонке Вторая'}).props.onPress();
  expect(jump).toHaveBeenCalledWith(1);
  screen.root.findAll((node:any)=>node.props.accessibilityRole==='button' &&
    typeof node.props.onPress==='function' && !node.props.accessibilityLabel)[0].props.onPress();
  expect(open).toHaveBeenCalledWith(card);
  await act(async()=>screen.unmount());
});
test('access menu keeps all actions, with no overflow permission for guests',async()=>{
  const items = ['one','two'].map(name=>({name,id:name,isArchived:false}));
  let screen:any;
  const labels=['Доступ','Изменить','Архивировать','Удалить'];
  await act(async()=>{screen=create(<Catalog items={items} hint="Найти" detail={row=>row.name}
    open={jest.fn()} actions={row=>row.id==='one' ? {title:row.name,actions:labels.map(text=>({text,onPress:jest.fn()}))} : undefined}/>);});
  expect(screen.root.findAllByProps({accessibilityLabel:'Действия · two'})).toHaveLength(0);
  await act(async()=>screen.root.findByProps({accessibilityLabel:'Действия · one'}).props.onPress());
  labels.forEach(label=>expect(screen.root.findByProps({label})).toBeTruthy());
  await act(async()=>screen.unmount());
});
test('sections expose selection and use touch navigation',async()=>{
  let screen:any;
  const select=jest.fn();
  await act(async()=>{screen=create(<SectionTabs items={[['a','Карточка'],['b','Чек-листы']]} value="a" select={select}/>);});
  const tabs=screen.root.findByType(ScrollView).findAll((n:any)=>n.props.accessibilityRole==='tab' && n.props.onPress);
  tabs[1].props.onPress();
  expect(select).toHaveBeenCalledWith('b');
  await act(async()=>screen.unmount());
});
