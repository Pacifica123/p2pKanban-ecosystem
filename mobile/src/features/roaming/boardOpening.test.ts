import {relayReason} from './nostrRelay';
import React from 'react';
import AsyncStorage from '@react-native-async-storage/async-storage';
import {setApiNodeOrigin} from '../../shared/api/client';
import {useLocalBoard, type LocalBoardRuntime} from '../localFirst/useLocalBoard';
import {loadLocalBoardState, persistBoardAndQueue} from '../localFirst/repository';
import {fetchBoardSnapshot} from '../localFirst/snapshot';
import {defaultBoardAppearance} from '../appearance/boardTheme';
import {LOCAL_SCHEMA_VERSION, type LocalBoardSnapshot, type LocalOperation} from '../localFirst/model';
import {primeBoard} from './primeBoards';
import {prepareSnapshot} from '../localFirst/prepareSnapshot';
import {ROAMING_PROTOCOL_VERSION, type RoamingCapability} from './types';

jest.mock('expo-crypto',()=>({randomUUID:()=>require('crypto').randomUUID()}));
jest.mock('@react-native-async-storage/async-storage', () => require('@react-native-async-storage/async-storage/jest/async-storage-mock'));
jest.mock('../../app/NetworkProvider',()=>({useNetwork:()=>({isOnline:true,networkType:'wifi'})}));
jest.mock('../auth/AuthProvider',()=>({useAuth:()=>({user:{id:'owner'}})}));
jest.mock('../reminders/service',()=>({}));
jest.mock('../sync/syncService',()=>({}));
jest.mock('../../shared/api/endpoints',()=>({}));
jest.mock('../localFirst/snapshot',()=>({fetchBoardSnapshot:jest.fn()}));
jest.mock('../../shared/storage/storage',()=>({sessionStorageKey:(k:string)=>k,readSessionJson:async (_:string,x:unknown)=>x}));
jest.mock('./storage',()=>({loadRoamingCapability:async (id:string)=>({...mockCap,boardId:id})}));
jest.mock('./service',()=>({
  loadRoamingCapability:async (id:string)=>({...mockCap,boardId:id}),
  pullRoamingBoard:()=>mockPull(),
}));
const {act,create}=require('react-test-renderer');
const boardId='board-A', workspaceId='w', at='2026-12-30';
const mockCap:RoamingCapability={formatVersion:1,protocolVersion:ROAMING_PROTOCOL_VERSION,boardId,workspaceId,
  boardKey:'key',boardTag:'tag',capabilityEpoch:1,canWrite:true,writerPublicKeys:[],
  relays:[],eventKind:1979,minimumRelayAcks:1,provisionedAt:at};
const seed:LocalBoardSnapshot={schemaVersion:LOCAL_SCHEMA_VERSION,workspaceId,appearance:defaultBoardAppearance(boardId),
  board:{id:boardId,workspaceId,name:'RA5',boardType:'kanban',isArchived:false,createdAt:at,updatedAt:at},
  columns:[],cards:[],cachedAt:at,checklistsHydratedAt:at,lastServerRefreshAt:null,checklistsByCardId:{}};
const mockPull=jest.fn();
const http=jest.mocked(fetchBoardSnapshot);
let resolveHttp:(v:LocalBoardSnapshot)=>void;
let screen:any, state:LocalBoardRuntime;
function Probe({id}:{id:string}){state=useLocalBoard(id,workspaceId,1,true,{active:false});return null;}
const render=async(id=boardId)=>act(async()=>{
  const el=React.createElement(Probe,{id});
  if(screen)screen.update(el);else screen=create(el);
});
const tick=async()=>act(async()=>{await new Promise(r=>setTimeout(r,15));});
beforeEach(async()=>{
  await AsyncStorage.clear();
  setApiNodeOrigin('http://192.168.1.1');
  mockPull.mockReset().mockRejectedValue(new Error('relay offline'));
  http.mockReset().mockImplementation(()=>new Promise(r=>{resolveHttp=r;}));
});
afterEach(async()=>{
  await act(async()=>screen?.unmount());
  screen=null;
  setApiNodeOrigin(null);
});
test('cold opening joins the list HTTP request before delayed relay completes',async()=>{
  let end!:()=>void;
  mockPull.mockImplementation(()=>new Promise((_,reject)=>{end=()=>reject(new Error('offline'));}));
  const list=primeBoard(workspaceId,seed.board,true);
  await render(); await tick();
  expect(state.hydrated).toBe(true);
  expect(state.opening).toBe(true);
  expect(state.snapshot).toBeNull();
  expect(http).toHaveBeenCalledTimes(1);
  await act(async()=>{resolveHttp(seed);await list;});
  expect(state.snapshot?.board.name).toBe('RA5');
  expect(state.refreshing).toBe(true);
  await act(async()=>end());
  expect(state.snapshot?.board.id).toBe(boardId);
});
test('a later committed change and the queue survive delayed HTTP',async()=>{
  const fetch=prepareSnapshot(mockCap,null);
  const local={...seed,board:{...seed.board,name:'local'}};
  const op:LocalOperation={id:'op',entityId:'c',boardId,accessEpoch:1,kind:'card.update',status:'pending',
    attempts:0,createdAt:at,lastError:null,payload:{input:{title:'local'}}};
  await persistBoardAndQueue(local,[op]);
  resolveHttp(seed);
  expect(await fetch).toBeNull();
  expect(await loadLocalBoardState(boardId)).toEqual({snapshot:local,operations:[op]});
});
test('a late response does not cross a switch or unmount',async()=>{
  await render(); await tick();
  const finishA=resolveHttp;
  await render('board-B'); await tick();
  await act(async()=>finishA(seed));
  expect(state.snapshot).toBeNull();
  await act(async()=>screen.unmount());
  screen=null;
  resolveHttp({...seed,board:{...seed.board,id:'board-B'}});
  await tick();
  expect(state.snapshot).toBeNull();
});
test('both routes fail, then retry can prepare a fresh copy',async()=>{
  http.mockRejectedValueOnce(new Error('http offline'));
  await render(); await tick();
  expect(state.opening).toBe(false);
  expect(state.snapshot).toBeNull();
  expect(state.lastError).toContain('relay offline');
  http.mockResolvedValueOnce(seed);
  await act(async()=>state.refresh());
  expect(state.snapshot?.board.id).toBe(boardId);
  expect(http).toHaveBeenCalledTimes(2);
});

test('a warm replica opens immediately without replacing the cache via HTTP',async()=>{
  await persistBoardAndQueue(seed,[]);
  await render(); await tick();
  expect(state.snapshot?.board.name).toBe('RA5');
  expect(http).not.toHaveBeenCalled();
});
test('never echo relay prose in a failure category',()=>{
  expect(relayReason('rate-limited: user text')).toBe('rate-limited');
  expect(relayReason('sensitive: user text')).toBe('other');
  expect(relayReason({})).toBe('unknown');
});
