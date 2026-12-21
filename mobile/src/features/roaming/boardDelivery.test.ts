import React from 'react';
import {AppState} from 'react-native';
import AsyncStorage from '@react-native-async-storage/async-storage';
import {finalizeEvent, getPublicKey, type Event} from 'nostr-tools/pure';
import {useLocalBoard, type LocalBoardRuntime} from '../localFirst/useLocalBoard';
import {loadBoardSnapshot, persistBoardAndQueue} from '../localFirst/repository';
import {defaultBoardAppearance} from '../appearance/boardTheme';
import {LOCAL_SCHEMA_VERSION, type LocalBoardSnapshot} from '../localFirst/model';
import {deriveBoardTag, roamingBase64, sealRoamingEvent} from './codec';
import {loadJournal, projectForScreen, projectJournal} from './journal';
import {pullRoamingBoard} from './service';
import {ROAMING_PROTOCOL_VERSION, type RoamingCapability, type RoamingBoardEvent} from './types';

jest.mock('@react-native-async-storage/async-storage', () => require('@react-native-async-storage/async-storage/jest/async-storage-mock'));
jest.mock('expo-crypto', () => ({randomUUID: () => require('crypto').randomUUID(),
  getRandomBytes: (n:number) => new Uint8Array(require('crypto').randomBytes(n))}));
jest.mock('../../app/NetworkProvider',()=>({useNetwork:()=>({isOnline:true,networkType:'wifi'})}));
jest.mock('../auth/AuthProvider',()=>({useAuth:()=>({user:{id:'owner'}})}));
jest.mock('../reminders/service',()=>({}));
jest.mock('../sync/syncService',()=>({}));
jest.mock('../../shared/api/endpoints',()=>({}));
jest.mock('../localFirst/snapshot',()=>({}));
jest.mock('../../shared/storage/storage', () => ({
  sessionStorageKey: (key:string) => 'lab/'+key, readSessionJson:async (_:string,x:unknown)=>x,
  writeSessionJson:async ()=>{},
}));
jest.mock('./storage', () => ({
  getOrCreateRoamingDeviceSecret: async () => new Uint8Array(32).fill(2),
  loadRoamingCapability: async () => mockCap,
}));
const uuid = ():string => require('crypto').randomUUID();
const frozen = require('./fixtures/frozen-card.json');
const {workspaceId,boardId,entityId:cardId}=frozen;
const at=frozen.occurredAt;
const key=new Uint8Array(32).fill(4);
const web=new Uint8Array(32).fill(5);
const mockCap:RoamingCapability={formatVersion:1,protocolVersion:ROAMING_PROTOCOL_VERSION,boardId,workspaceId,
  boardKey:roamingBase64.encode(key),boardTag:deriveBoardTag(key,boardId),capabilityEpoch:1,canWrite:true,
  writerPublicKeys:[getPublicKey(web)],relays:['r1','r2'],eventKind:1979,minimumRelayAcks:2,provisionedAt:at};
function signed(event:RoamingBoardEvent) {
  return finalizeEvent({kind:1979,created_at:123,tags:[['d',mockCap.boardTag]],
    content:sealRoamingEvent(event,key,mockCap.boardTag,new Uint8Array(require('crypto').randomBytes(24)))},web);
}

test.each(['stream','activity','baseline','recovery'])(
  'Wi-Fi / %s: receive Web toggle and deletion before second ACK, then reopen',async route=>{
  const {act,create}=require('react-test-renderer');
  await AsyncStorage.clear();
  const checklistId=uuid(), gone=uuid();
  const seed:LocalBoardSnapshot={schemaVersion:LOCAL_SCHEMA_VERSION,workspaceId,appearance:defaultBoardAppearance(boardId),
    board:{id:boardId,workspaceId,name:'board',boardType:'kanban',isArchived:false,createdAt:at,updatedAt:at},
    columns:[{id:frozen.payload.card.columnId,boardId,name:'column',position:1,createdAt:at,updatedAt:at}],
    cards:[frozen.payload.card,{...frozen.payload.card,id:gone}],cachedAt:at,
    checklistsHydratedAt:at,lastServerRefreshAt:null,
    checklistsByCardId:{[cardId]:[{id:checklistId,cardId,title:'list',position:1,items:[],createdAt:at,updatedAt:at}]}};
  await persistBoardAndQueue(seed,[]);
  const incoming:Event[]=[];
  const sends:string[]=[];
  let hold=false, online=false;
  const release:Array<()=>void>=[];
  let reads=0;
  class Socket {
    onopen?:()=>void;
    onmessage?:(e:{data:string})=>void;
    constructor(public url:string){queueMicrotask(()=>this.onopen?.());}
    close(){}
    send(raw:string){
      const [type,body,filter]=JSON.parse(raw);
      const receive=(...frame:unknown[])=>this.onmessage?.({data:JSON.stringify(frame)});
      if(type==='EVENT'){
        sends.push(body.id);
        const ack=()=>receive('OK',body.id,online || this.url==='r1','offline');
        if(hold && this.url==='r2') release.push(ack);
        else ack();
      } else if(type==='REQ'){
        if(filter['#d'][0]===mockCap.boardTag){
          reads++;
        }
        if(this.url==='r1' && filter.until===undefined)
          for(const event of incoming) if(event.tags[0]![1]===filter['#d'][0]) receive('EVENT',body,event);
        receive('EOSE',body);
      }
    }
  }
  const original=globalThis.WebSocket;
  globalThis.WebSocket=Socket as unknown as typeof WebSocket;
  const intervals=jest.spyOn(globalThis,'setInterval');
  const previous=AppState.currentState;
  AppState.currentState='active';
  let screen:any, state!:LocalBoardRuntime;
  function Probe(){state=useLocalBoard(boardId,workspaceId,1);return null;}
  async function waitFor(ready:()=>boolean){
    for(let i=0;i<100 && !ready();i++) await act(async()=>{await new Promise(r=>setTimeout(r,5));});
    expect(ready()).toBe(true);
  }
  const mount=async()=>{
    const initial=reads;
    await act(async()=>{screen=create(React.createElement(Probe));});
    await waitFor(()=>reads>initial && !state.refreshing && !state.flushing);
  };
  try {
    await mount();
    await act(async()=>{await state.createChecklistItem(cardId,checklistId,'phone');});
    await waitFor(()=>sends.length>=2 && !state.flushing);
    expect(state.lastError).toContain('1 из 2');
    const before=await loadJournal(mockCap,null);
    expect(before.pending).toHaveLength(1);
    const item=state.getCardChecklists(cardId)[0]!.items[0]!;
    const toggle={...frozen,eventId:uuid(),logicalClock:before.clock+1,fieldMask:['checklists'],
      payload:{card:frozen.payload.card,checklistDelta:{kind:'checklist_item.put',cardId,checklistId,
        itemId:item.id,fieldMask:['isDone'],item:{...item,isDone:true}}}};
    const deletion={...frozen,eventId:uuid(),entityId:gone,operation:'card.delete',fieldMask:['__lifecycle'],
      logicalClock:before.clock+2,replicaSeq:frozen.replicaSeq+1,payload:{deletedAt:at}};
    const goal={...seed,cards:[frozen.payload.card],checklistsByCardId:{
      [cardId]:[{...seed.checklistsByCardId[cardId]![0]!,items:[{...item,isDone:true}]}]}};
    const envelope={...frozen,eventId:uuid(),entityId:boardId,entityType:'board',
      logicalClock:1,replicaSeq:frozen.replicaSeq+2,fieldMask:[]};
    if(route==='recovery') {
      const sealed=sealRoamingEvent({...envelope,operation:'board.recovery/1',payload:{goal,facts:[toggle,deletion]}},
        key,mockCap.boardTag,new Uint8Array(require('crypto').randomBytes(24)));
      const record=(suffix:string,content:string)=>finalizeEvent({kind:1979,created_at:124,
        tags:[['d',mockCap.boardTag+suffix]],content},web);
      const page=record('.r1.p',sealed);
      incoming.push(page,record('.r1',JSON.stringify({v:1,ids:[page.id]})));
    } else if(route==='baseline') {
      const stamp=({logicalClock,eventId,replicaId}:RoamingBoardEvent)=>({logicalClock,eventId,replicaId});
      incoming.push(signed({...envelope,operation:'board.snapshot',fieldMask:['*'],payload:{
        snapshot:goal,fieldVersions:{[gone+':__lifecycle']:stamp(deletion),
          [item.id+':checklist_item.isDone']:stamp(toggle)}}}));
    } else {
      incoming.push(signed(toggle),signed(deletion));
      if(route==='activity') {
        await pullRoamingBoard(mockCap,null,{mode:'incremental'});
        incoming.length=0;
      }
    }
    const tick=intervals.mock.calls.find(([,ms])=>ms===15000)![0] as ()=>void;
    const clock=jest.spyOn(Date,'now').mockReturnValue(Date.now()+60000);
    hold=true;
    await act(async()=>{tick();});
    await waitFor(()=>release.length>0);
    clock.mockRestore();
    if(route==='recovery') {
      const check=intervals.mock.calls.find(([,ms])=>ms===45000)![0] as ()=>void;
      await act(async()=>{check();});
    }
    await waitFor(()=>state.getCardChecklists(cardId)[0]?.items[0]?.isDone===true);
    expect(state.flushing).toBe(true);
    expect(state.pendingCount).toBe(1);
    expect(state.snapshot!.cards.map(c=>c.id)).toEqual([cardId]);
    expect((await loadBoardSnapshot(boardId))!.cards[0]!.checklistCompletedItemCount).toBe(1);
    hold=false;
    await act(async()=>{release.splice(0).forEach(f=>f());});
    await waitFor(()=>!state.flushing);
    expect(state.lastError).toContain('1 из 2');
    await act(async()=>{screen.unmount();});
    incoming.length=0;
    await mount();
    expect(state.getCardChecklists(cardId)[0]!.items[0]!.isDone).toBe(true);
    expect(state.snapshot!.cards.map(c=>c.id)).toEqual([cardId]);
    expect((await loadJournal(mockCap,null)).pending).toEqual(before.pending);
    online=true;
    await act(async()=>{await state.refresh();});
    await waitFor(()=>state.pendingCount===0 && !state.flushing);
    expect(state.lastError).toBeNull();
    expect((await loadJournal(mockCap,null)).pending).toEqual([]);
    expect(state.getCardChecklists(cardId)[0]!.items[0]!.isDone).toBe(true);
    expect(new Set(sends).size).toBe(1);
  } finally {
    await act(async()=>{screen?.unmount();release.forEach(f=>f());});
    AppState.currentState=previous;
    globalThis.WebSocket=original;
    jest.restoreAllMocks();
  }
},15000);

test('time-sliced replay yields to another task, preserves ordering and checks cancellation',async()=>{
  const journal={epoch:1,seed:null,clock:5000,pending:[],events:Array.from({length:5000},(_,i)=>({
    ...frozen,eventId:uuid(),logicalClock:5000-i,operation:'board.activity'}))};
  const reference=projectJournal(journal);
  let clock=0;
  const time=jest.spyOn(Date,'now').mockImplementation(()=>++clock);
  try {
    let ran=false;
    setTimeout(()=>{ran=true;},0);
    expect(await projectForScreen(journal)).toEqual(reference);
    expect(ran).toBe(true);
    const cancel=new AbortController();
    setTimeout(()=>cancel.abort(),0);
    await expect(projectForScreen(journal,cancel.signal)).rejects.toThrow('Синхронизация остановлена');
  } finally {time.mockRestore();}
});
