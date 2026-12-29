import React from 'react';
import {StyleSheet, View} from 'react-native';
import {CardPreview} from './BoardScreen';
import {Button} from '../../shared/ui/primitives';
jest.mock("../auth/AuthProvider",()=>({useAuth:()=>({user:null})}));

jest.mock('../appearance/AppearanceProvider',()=>({useAppearance:()=>({preferences:{}})}));
jest.mock('@react-navigation/native',()=>({}));
jest.mock('../../app/NetworkProvider',()=>({}));
jest.mock('../../app/ColorOverrideProvider',()=>({}));
jest.mock('../../app/theme',()=>({radius:{sm:4,md:6},spacing:{xs:4,sm:8,md:12,lg:16},useAppColors:()=>({})}));
jest.mock('../../shared/api/endpoints',()=>({}));
jest.mock('../../shared/ui/primitives',()=>({Button:()=>null}));
jest.mock('../cards/CardDetailsModal',()=>({}));
jest.mock('../appearance/BoardAppearanceModal',()=>({}));
jest.mock('../localFirst/useLocalBoard',()=>({}));

const {act,create}=require('react-test-renderer');
test.each([true,false])('card has one full-size open target, controls stay separate (edit %s)',async edit=>{
  const open=jest.fn(), up=jest.fn(), drag=jest.fn();
  const card=require('../roaming/fixtures/frozen-card.json').payload.card;
  let screen:any;
  try {
    await act(async()=>{screen=create(<CardPreview card={card} operationState={null}
      palette={{} as any} appearance={{} as any} draggable={edit}
      onMoveUp={edit ? up : undefined} onPress={open}
      onDragStart={drag} onDragMove={jest.fn()} onDragEnd={jest.fn()} onDragCancel={jest.fn()}/>);});
    const root=screen.root.findAllByType(View)[0];
    const targets=root.findAll(({props}:any)=>props.accessibilityRole==='button' &&
      typeof props.onPress==='function' && typeof props.style==='function');
    expect(targets).toHaveLength(1);
    expect(StyleSheet.flatten(targets[0].props.style({pressed:false}))).toMatchObject({
      position:'absolute',top:0,bottom:0,left:0,right:0});
    expect(root.findAllByType(View).filter((v:any)=>v.props.pointerEvents==='none')).toHaveLength(2);
    expect(root.findAllByType(View).filter((v:any)=>v.props.pointerEvents==='box-none')).toHaveLength(edit?2:1);
    const buttons=root.findAllByType(Button);
    expect(buttons).toHaveLength(edit?2:0);
    if(edit) {
      buttons[0].props.onPress();
      expect(up).toHaveBeenCalledTimes(1);
      expect(root.findAllByType(View).some((v:any)=>v.props.accessibilityRole==='adjustable')).toBe(true);
    }
    expect(open).not.toHaveBeenCalled();
    targets[0].props.onPress();
    expect(open).toHaveBeenCalledTimes(1);
    expect(drag).not.toHaveBeenCalled();
  } finally {await act(async()=>screen?.unmount());}
});
