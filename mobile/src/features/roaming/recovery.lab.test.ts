import {journalEntries,setJournalDebugMode} from '../../shared/errorReport/journal';
const marks=(source:string) => journalEntries().filter(e=>e.source===source && e.line.includes('{'))
  .map(e=>JSON.parse(e.line.slice(e.line.indexOf('{'))));
import React from 'react';
import {primeWorkspaceBoards} from './primeBoards';
import {useLocalBoard, type LocalBoardRuntime} from '../localFirst/useLocalBoard';
import {loadBoardSnapshot,persistBoardAndQueue} from '../localFirst/repository';
import {saveRingWriters,resetRingWritersForTests} from '../ring/writers';
import AsyncStorage from '@react-native-async-storage/async-storage';
import {commitLocalOperation, flushReplicaJournal, recoverLocalReplica, pullRoamingBoard} from './service';
import {decodeBoardKey, deriveBoardTag} from './codec';
import {recoverFromWriters, recoveryDigest} from './recovery';
import {applyOperation, type LocalOperation, type LocalBoardSnapshot} from '../localFirst/model';
import {loadJournal, saveJournal, mergeJournal, projectJournal} from './journal';
import {ROAMING_PROTOCOL_VERSION, type RoamingCapability} from './types';
import {getPublicKey} from 'nostr-tools/pure';
jest.mock('@react-native-async-storage/async-storage', () => require('@react-native-async-storage/async-storage/jest/async-storage-mock'));
jest.mock('expo-crypto', () => ({randomUUID: () => require('crypto').randomUUID(),getRandomBytes: (n:number) => new Uint8Array(require('crypto').randomBytes(n))}));
jest.mock('../../app/NetworkProvider',()=>({useNetwork:()=>({isOnline:true,networkType:'cellular'})}));
jest.mock('../auth/AuthProvider',()=>({useAuth:()=>({user:{id:'owner'}})}));
jest.mock('../reminders/service',()=>({}));
jest.mock('../sync/syncService',()=>({}));
jest.mock('../../shared/api/endpoints',()=>({}));
jest.mock('../localFirst/snapshot',()=>({}));
jest.mock('../../shared/storage/storage', () => ({
  sessionStorageKey: (key:string) => 'lab/'+key,
  readSessionJson:async (key:string,fallback:unknown) => JSON.parse(await require('@react-native-async-storage/async-storage').getItem('lab/'+key) || 'null') ?? fallback,
  writeSessionJson:async (key:string,value:unknown) => require('@react-native-async-storage/async-storage').setItem('lab/'+key,JSON.stringify(value)),
}));

jest.mock('./storage', () => ({
  getOrCreateRoamingDeviceSecret: async () => new Uint8Array(32).fill(2),
  loadRoamingCapability: async () => mockCap,
}));
let mockCap:RoamingCapability;

const path = process.env.LAB_CASE;
const fs = require('fs');
const lab = path ? test : test.skip;
lab('cached Android runtime over loopback, original stream absent, writer stopped',async () => {
  (globalThis as any).WebSocket = require('ws');
  await AsyncStorage.clear();
  const {meta,seed,end,author,card,gone,dest,key}=JSON.parse(fs.readFileSync(path,'utf8'));
  const {boardId,workspaceId}=seed;
  await saveRingWriters([author]); resetRingWritersForTests();
  mockCap={formatVersion:1,protocolVersion:ROAMING_PROTOCOL_VERSION,boardId,workspaceId,boardKey:key,
    boardTag:deriveBoardTag(decodeBoardKey(key),boardId),capabilityEpoch:2,canWrite:true,
    writerPublicKeys:[getPublicKey(new Uint8Array(32).fill(2))],
    relays:['ws://127.0.0.1:17391','ws://127.0.0.1:17392'],eventKind:1979,minimumRelayAcks:2,provisionedAt:seed.occurredAt};
  const cap=mockCap;
  expect(seed.payload.snapshot.columns.some((col:{id:string})=>col.id===dest)).toBe(!process.env.LAB_LATE_COLUMN);
  const initial=mergeJournal(await loadJournal(cap,seed.payload.snapshot),[seed]);
  const legacy=projectJournal(mergeJournal(initial,[end])).snapshot!;
  expect(legacy.cards.find(c=>c.id===card)?.title).toBe('old');
  console.log('Legacy S0 + S1 without D retained old title');
  await saveJournal(boardId,initial);
  const old=projectJournal(initial).snapshot!;
  const op:LocalOperation={id:require('crypto').randomUUID(),boardId,entityId:card,kind:'card.update',
    status:'pending',accessEpoch:2,createdAt:new Date().toISOString(),attempts:0,lastError:null,
    payload:{input:{description:'local-android'}}};
  const local=await commitLocalOperation(cap,op,applyOperation(old,op),old);
  const before=await loadJournal(cap,null);
  fs.writeFileSync(path+'.forge','');
  try { await expect(recoverFromWriters(cap,old)).rejects.toThrow(); }
  finally { fs.unlinkSync(path+'.forge'); }
  expect(await loadJournal(cap,null)).toEqual(before);
  fs.writeFileSync(path+'.gap','');
  try { await expect(recoverFromWriters(cap,old)).rejects.toThrow(); }
  finally { fs.unlinkSync(path+'.gap'); }
  expect(await loadJournal(cap,null)).toEqual(before);
  await saveRingWriters(['f'.repeat(64)]);
  await expect(recoverFromWriters(cap,old)).rejects.toThrow();
  await saveRingWriters([author]); resetRingWritersForTests();
  await expect(recoverFromWriters({...cap,capabilityEpoch:3},old)).rejects.toThrow();
  expect(await loadJournal(cap,null)).toEqual(before);
  setJournalDebugMode(true);
  const begin=Date.now();
  const direct=JSON.parse(fs.readFileSync(path,'utf8')).direct;
  const forged=JSON.parse(JSON.stringify(direct));
  forged[0].content='tampered';
  const offline={...cap,relays:[]};
  await expect(recoverFromWriters(offline,old,undefined,undefined,forged)).rejects.toThrow();
  await expect(recoverFromWriters(offline,old,undefined,undefined,direct.slice(1))).rejects.toThrow();
  expect(await loadJournal(cap,null)).toEqual(before);
  const lan=await recoverFromWriters(offline,old,undefined,undefined,direct);
  expect(lan.targets).toEqual([recoveryDigest(end.payload.snapshot)]);
  expect((await loadJournal(cap,null)).pending).toEqual([local.eventId]);
  console.log('Direct signed pages restored with zero relays, pending edit kept');
  await saveJournal(boardId,before);
  const result=await recoverFromWriters(cap,old);
  const view=(await recoverLocalReplica(cap,null))!;
  const after=await loadJournal(cap,null);
  const target={...meta,columns:end.payload.snapshot.columns.length,cards:end.payload.snapshot.cards.length};
  expect(marks('recovery').find(e=>e.stage==='validated')).toMatchObject(target);
  console.log('Recovery elapsed ms',Date.now()-begin,'journal events',after.events.length);
  expect(after.pending).toEqual([local.eventId]);
  expect(after.events.find(e=>e.eventId===local.eventId)).toEqual(local);
  expect(result.targets).toEqual([recoveryDigest(end.payload.snapshot)]);
  expect(view.columns.filter(c=>c.id===dest)).toHaveLength(1);
  expect(view.cards.find(c=>c.id===card)).toMatchObject({title:'edit-501',description:'local-android',columnId:dest,position:55});
  expect(view.cards.some(c=>c.id===gone)).toBe(false);
  if (process.env.LAB_LATE_COLUMN) {
    expect(view.cards.filter(c=>c.columnId===dest)).toHaveLength(2);
    expect(view.cards.find(c=>c.title==='new-0')).toMatchObject({columnId:dest,position:77});
  }
  expect(view.cards.length).toBe(25);
  expect(view.checklistsByCardId[card]?.[0]?.items[0]?.isDone).toBe(true);
  await recoverFromWriters(cap,null);
  expect(await loadJournal(cap,null)).toEqual(after);
  expect(marks('recovery').find(e=>e.stage==='cached')).toMatchObject(target);
  const legacyCache=JSON.parse(JSON.stringify(after));
  delete legacyCache.recovery[author].goal;
  await saveJournal(boardId,legacyCache);
  await recoverFromWriters(cap,null);
  for(let i=0;i<200 && !marks('recovery').some(e=>e.stage==='cached-verified');i++)
    await new Promise(r=>setTimeout(r,25));
  expect(marks('recovery').find(e=>e.stage==='cached-verified')).toMatchObject(target);
  expect(await loadJournal(cap,null)).toEqual(legacyCache);
  console.log('Web publication matched validated, cached and legacy cached-verified');
  await saveJournal(boardId,after);
  const fact=after.events.find(e => e.operation==='card.put' && e.entityId===card && e.payload.card && (e.payload.card as {title:string}).title==='edit-501')!;
  const collision=mergeJournal(before,[{...fact, payload:{...fact.payload,card:{...(fact.payload.card as object),title:'conflicting'}}}]);
  await saveJournal(boardId,collision);
  await expect(recoverFromWriters(cap,null)).rejects.toThrow();
  expect(await loadJournal(cap,null)).toEqual(collision);
  await saveJournal(boardId,before);
  const rename: LocalOperation={...op,id:require('crypto').randomUUID(),payload:{input:{title:'newer local'}}};
  const newer=await commitLocalOperation(cap,rename,applyOperation(old,rename),old);
  expect(newer.logicalClock).toBeGreaterThan(fact.logicalClock);
  await recoverFromWriters(cap,null);
  expect((await recoverLocalReplica(cap,null))!.cards.find(c=>c.id===card)?.title).toBe('newer local');
  expect((await loadJournal(cap,null)).pending).toEqual([local.eventId,newer.eventId]);
  console.log('Tampered page, missing page, outsider, wrong epoch, colliding ID, newer local title and retained pending IDs checked');
  await saveJournal(boardId,after);
  await flushReplicaJournal(cap);
  fs.writeFileSync(path+'.signed',JSON.stringify((await loadJournal(cap,null)).wire![local.eventId]));
  const replay=(await pullRoamingBoard(cap,null)).snapshot!;
  expect(recoveryDigest(replay)).toBe(recoveryDigest(view));
  expect((await loadJournal(cap,null)).pending).toEqual([]);
  fs.writeFileSync(path+'.mobile',JSON.stringify(replay));
  fs.writeFileSync(path+'.restart',JSON.stringify({cap,journal:await loadJournal(cap,null)}));
},30000);
lab('compare returned PostgreSQL projection against Android',async ()=>{
  const read=(name:string)=>JSON.parse(fs.readFileSync(name,'utf8')) as LocalBoardSnapshot;
  const web=recoveryDigest(read(process.env.LAB_RESULT!));
  const android=recoveryDigest(read(path+'.mobile'));
  console.log('Web digest',web,'Android digest',android);
  expect(web).toBe(android);
  (globalThis as any).WebSocket = require('ws');
  const {act,create}=require('react-test-renderer');
  const {seed,end,author}=JSON.parse(fs.readFileSync(path,'utf8'));
  const {cap,journal}=JSON.parse(fs.readFileSync(path+'.restart','utf8'));
  mockCap=cap;
  await saveRingWriters([author]);
  resetRingWritersForTests();
  // Reopen from the old UI cache. The newer journal also contains a
  // conventional S1, as if Activity had already consumed the regular inbox.
  await persistBoardAndQueue(seed.payload.snapshot,[]);
  const legacyOnly=mergeJournal({...journal,recovery:{},events:journal.events.filter(
    (e:{eventId:string})=> e.eventId===seed.eventId || journal.wire[e.eventId])},[end]);
  expect(recoveryDigest(projectJournal(legacyOnly).snapshot!)).not.toBe(web);
  await saveJournal(cap.boardId,legacyOnly);
  let state!:LocalBoardRuntime;
  function Probe(){state=useLocalBoard(cap.boardId,cap.workspaceId,2);return null;}
  const {AppState}=require('react-native');
  const previous=AppState.currentState;
  const late=!!process.env.LAB_LATE_COLUMN;
  AppState.currentState=late?'background':'active';
  const listen=AppState.addEventListener;
  setJournalDebugMode(true);
  const listeners=new Set<(state:string)=>void>();
  AppState.addEventListener=(_:string,callback:(state:string)=>void)=>{
    listeners.add(callback);
    return {remove:()=>listeners.delete(callback)};
  };
  let screen:any;
  try {
    await act(async()=>{screen=create(React.createElement(Probe));});
    if(late) {
      for(let i=0;i<100 && !listeners.size;i++) await act(async()=>{await new Promise(r=>setTimeout(r,10));});
      expect(listeners.size).toBeGreaterThan(0);
      expect(state.recoveryNote).toBeFalsy();
      AppState.currentState='active';
      await act(async()=>{listeners.forEach(fn=>fn('active'));});
    }
    for(let i=0;i<100 && (state.recoveryStatus!=='matched' || state.refreshing);i++)
      await act(async()=>{await new Promise(r=>setTimeout(r,25));});
    expect(state.lastError).toBeNull();
    expect(state.recoveryStatus).toBe('matched');
    expect(recoveryDigest(state.snapshot!)).toBe(web);
    expect(recoveryDigest((await loadBoardSnapshot(cap.boardId))!)).toBe(web);
    const disk=marks('recovery-disk').find(e=>e.sameScope);
    expect(disk).toBeDefined();
    expect(marks('recovery-screen').find(e=>e.attempt===disk.attempt)).toMatchObject({
      board:disk.board,columns:disk.columns,cards:disk.cards});
    console.log('Reopened React hook and persisted UI projection matched independently');
  } finally {AppState.addEventListener=listen;AppState.currentState=previous;await act(async()=>screen?.unmount());}
  await persistBoardAndQueue(seed.payload.snapshot,[]);
  await saveJournal(cap.boardId,legacyOnly);
  const summary=await primeWorkspaceBoards(cap.workspaceId,[seed.payload.snapshot.board],false);
  expect(summary.prepared).toBe(1);
  expect(recoveryDigest((await loadBoardSnapshot(cap.boardId))!)).toBe(web);
  console.log('Remote board list repaired cached replica without opening it');
},15000);

// Dot test-only: genuine Web bundle reads across separate JS processes.
// State is persisted to a synthetic file between processes (native AsyncStorage mock).
lab(
  'dot-short-old target phenotype',
  async () => {
    (globalThis as any).WebSocket = require('ws');
    await AsyncStorage.clear();
    const { seed, end, author, key, dest } = JSON.parse(fs.readFileSync(path, 'utf8'));
    const { boardId, workspaceId } = seed;
    await saveRingWriters([author]);
    resetRingWritersForTests();
    mockCap = {
      formatVersion: 1,
      protocolVersion: ROAMING_PROTOCOL_VERSION,
      boardId,
      workspaceId,
      boardKey: key,
      boardTag: deriveBoardTag(decodeBoardKey(key), boardId),
      capabilityEpoch: 2,
      canWrite: true,
      writerPublicKeys: [getPublicKey(new Uint8Array(32).fill(2))],
      relays: ['ws://127.0.0.1:17391', 'ws://127.0.0.1:17392'],
      eventKind: 1979,
      minimumRelayAcks: 2,
      provisionedAt: seed.occurredAt,
    };
    const cap = mockCap;
    const old = seed.payload.snapshot;
    await persistBoardAndQueue(old, []);
    await saveJournal(boardId, mergeJournal(await loadJournal(cap, old), [seed]));
    const r = await recoverFromWriters(cap, old);
    const v = (await recoverLocalReplica(cap, null))!;
    expect(v.columns).toHaveLength(3);
    expect(v.cards).toHaveLength(4);
    expect(v.columns.some((c) => c.id === dest)).toBe(false);
    expect(r.incomplete).toBe(false);
    expect(r.targets).toEqual([recoveryDigest(v)]);
    expect(end.payload.snapshot.columns).toHaveLength(4);
    expect(end.payload.snapshot.cards).toHaveLength(5);
    expect(recoveryDigest(v)).not.toBe(recoveryDigest(end.payload.snapshot));
    // Confirm the actual runtime status on the existing UI, not merely a computed digest.
    const { AppState } = require('react-native');
    const prev = AppState.currentState;
    AppState.currentState = 'active';
    let state!: LocalBoardRuntime;
    function Probe() {
      state = useLocalBoard(cap.boardId, cap.workspaceId, 2);
      return null;
    }
    const { act, create } = require('react-test-renderer');
    let screen: any;
    try {
      await act(async () => {
        screen = create(React.createElement(Probe));
      });
      const mixed = process.env.LAB_SCENARIO === 'mixed';
      for (
        let i = 0;
        i < 200 && (state.recoveryStatus !== (mixed ? 'different' : 'matched') || state.refreshing);
        i++
      )
        await act(async () => {
          await new Promise((r) => setTimeout(r, 25));
        });
      expect(state.snapshot?.columns).toHaveLength(3);
      if (mixed) {
        expect(state.recoveryStatus).toBe('different');
        expect(state.snapshot?.cards).toHaveLength(5);
        expect(state.snapshot?.cards.filter((c) => c.columnId === dest)).toHaveLength(2);
        console.log('Mixed delivery: five cards including two awaiting the new column');
      } else {
        expect(state.recoveryStatus).toBe('matched');
        expect(state.snapshot?.cards).toHaveLength(4);
        expect(recoveryDigest((await loadBoardSnapshot(cap.boardId))!)).toBe(recoveryDigest(v));
        console.log('Old head matched 3/4 while Web had 4/5');
      }
    } finally {
      AppState.currentState = prev;
      await act(async () => screen?.unmount());
    }
    fs.writeFileSync(
      path + '.short-restart',
      JSON.stringify({ cap, journal: await loadJournal(cap, null), v: await loadBoardSnapshot(boardId) }),
    );
    console.log('EXACT old-vs-new 3/4 vs 4/5; verified old head only, not current Web goal');
  },
  20000,
);
lab(
  'dot-short-new newest head catch-up after process restart',
  async () => {
    (globalThis as any).WebSocket = require('ws');
    const { seed, end, author, dest, moved, new_card } = JSON.parse(fs.readFileSync(path, 'utf8'));
    const { cap, journal, v } = JSON.parse(fs.readFileSync(path + '.short-restart', 'utf8'));
    mockCap = cap;
    await saveRingWriters([author]);
    resetRingWritersForTests();
    await persistBoardAndQueue(v, []);
    await saveJournal(cap.boardId, journal);
    const { AppState } = require('react-native');
    const prev = AppState.currentState;
    AppState.currentState = 'active';
    let state!: LocalBoardRuntime;
    function Probe() {
      state = useLocalBoard(cap.boardId, cap.workspaceId, 2);
      return null;
    }
    const { act, create } = require('react-test-renderer');
    let screen: any;
    setJournalDebugMode(true);
    try {
      await act(async () => {
        screen = create(React.createElement(Probe));
      });
      for (let i = 0; i < 200 && (state.recoveryStatus !== 'matched' || state.refreshing); i++)
        await act(async () => {
          await new Promise((r) => setTimeout(r, 25));
        });
      const after = state.snapshot!;
      expect(state.recoveryStatus).toBe('matched');
      expect(after.columns).toHaveLength(4);
      expect(after.cards).toHaveLength(5);
      for (const id of moved) expect(after.cards.find((c) => c.id === id)?.columnId).toBe(dest);
      expect(after.cards.some((c) => c.id === new_card)).toBe(true);
      expect(recoveryDigest(after)).toBe(recoveryDigest(end.payload.snapshot));
      expect(recoveryDigest((await loadBoardSnapshot(cap.boardId))!)).toBe(recoveryDigest(after));
      console.log(
        'EXACT newest head: React state and persisted UI 4/5, both moves applied, digest matches Web',
      );
    } finally {
      AppState.currentState = prev;
      await act(async () => screen?.unmount());
    }
  },
  20000,
);
