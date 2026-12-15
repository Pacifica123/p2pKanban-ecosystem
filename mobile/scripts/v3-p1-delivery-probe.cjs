// P1 deterministic no-dependency transport/integration probe; real TypeScript sources.
// node scripts/v3-p1-delivery-probe.cjs [path/to/mobile]
// Mocked signature, ciphertext, storage, timer and reducer; NOT Android or real crypto.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Module = require('node:module');
let ts;
try { ts=require(process.env.V3_TYPESCRIPT_PATH || 'typescript'); }
catch {
 const {execFileSync}=require('node:child_process');
 ts=require(path.join(execFileSync('npm',['root','-g'],{encoding:'utf8'}).trim(),'typescript'));
}
const root = path.resolve(process.argv[2] || path.join(__dirname,'..'));
const originalLoad = Module._load;
const storage = new Map();
const queries = [];
const available = new Map();
let behavior = 'normal';
let gated = [];
const lifecycleSubscribers=[];const diagnosticRecords=[];
const appState={currentState:'active',addEventListener:(_type,fn)=>{lifecycleSubscribers.push(fn);return {remove(){const i=lifecycleSubscribers.indexOf(fn);if(i>=0)lifecycleSubscribers.splice(i,1);}}}};
const state = {seenEventIds:[],fieldVersions:{},tombstones:{},checklistTombstones:{},checklistItemTombstones:{},lastRelayPullAt:0};
const cap = {formatVersion:1,protocolVersion:'p2p-kanban-roaming/1',workspaceId:'W',boardId:'B',boardKey:'K',boardTag:'tag',capabilityEpoch:1,
 relays:['relay','offline'],eventKind:1979,minimumRelayAcks:1,writerPublicKeys:['writer']};
const wire = (i,stamp=i,valid=true) => ({id:'id'+i,kind:1979,created_at:stamp,pubkey:'writer',tags:[['d','tag']],sig:'sig',content:'id'+i,valid});
function install(mode, history=[], other=[]) {
 queries.length=0; available.clear(); gated=[];behavior=mode; storage.clear();
 available.set('relay',history);available.set('secondary',other);
}
class ControlledSocket {
 constructor(url) { this.url=url; this.isClosed=false; queueMicrotask(() => {
   if (url==='offline') this.onerror?.(); else this.onopen?.();
 }); }
 send(raw) {
  const [cmd,sub,filter] = JSON.parse(raw);
  if (cmd!=='REQ') return;
  queries.push({url:this.url,filter});
  const deliver=()=>{
   if(this.isClosed) return;
   const events = (available.get(this.url)||[]).filter(e=>e.created_at <= (filter.until??Infinity) && e.created_at >= (filter.since??0));
   events.sort((a,b)=>b.created_at-a.created_at || b.id.localeCompare(a.id));
   const count=behavior==='ignore-until' ? 250 : behavior==='cap100'?100:Math.min(filter.limit??500,500);
   const source = behavior==='ignore-until' ? [...(available.get(this.url)||[])].sort((a,b)=>b.created_at-a.created_at) : events;
   const selected = behavior==='poison' && filter.until===undefined
     ? [...source.slice(0,count-1),wire(990,0,false)] : source.slice(0,count);
   for(const e of selected) this.onmessage?.({data:JSON.stringify(['EVENT',sub,e])});
   if(behavior==='partial') this.onclose?.();
   else this.onmessage?.({data:JSON.stringify(['EOSE',sub])});
  };
  if (behavior==='gate') gated.push(deliver); else queueMicrotask(deliver);
 }
 close() {this.isClosed=true;}
}
global.WebSocket=ControlledSocket;
require.extensions['.ts']=(mod,filename)=>{
 const t=ts.transpileModule(fs.readFileSync(filename,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020,esModuleInterop:true},fileName:filename,reportDiagnostics:true});
 assert.equal((t.diagnostics||[]).filter(d=>d.category===ts.DiagnosticCategory.Error).length,0,filename);
 mod._compile(t.outputText,filename);
};
Module._load=function(id,parent,main){
 if(id==='react-native') return {AppState:appState};
 if(id==='nostr-tools/pure') return {verifyEvent:e=>e.valid!==false};
 if(id==='expo-crypto') return {};
 if(id==='@react-native-async-storage/async-storage') return {getItem:async k=>storage.get(k)??null,setItem:async(k,v)=>{storage.set(k,v)}};
 if(id==='../../shared/storage/storage') return {sessionStorageKey:k=>k};
 if(id==='../../shared/errorReport/journal') return {trace:()=>{}};
 if(id==='../errorReport/journal') return {isJournalDebugMode:()=>true,trace:(_type,make)=>diagnosticRecords.push(JSON.parse(make()))};
 if(id==='../../shared/debug/pullTrace') return {startPullTrace:()=>undefined};
 if(id==='./codec') return {decodeBoardKey:()=>new Uint8Array(32),deriveBoardTag:()=>cap.boardTag,
  openRoamingEvent:c=>({eventId:c,workspaceId:cap.workspaceId,boardId:cap.boardId,capabilityEpoch:cap.capabilityEpoch,
    logicalClock:1,payload:{},operation:'board.activity'})};
 if(id==='./merge') return {EMPTY_ROAMING_APPLY_STATE:state,applyRoamingEvents:(seed,s,events)=>({snapshot:seed,state:s,applied:events.length})};
 if(['./activity','../deviceLink/protocol','../localFirst/model','./storage'].includes(id)) return {};
 if(id==='../ring/writers') return {ringWriters:async()=>new Set()};
 return originalLoad.call(this,id,parent,main);
};
const relay=require(path.join(root,'src/features/roaming/nostrRelay.ts'));
const service=require(path.join(root,'src/features/roaming/service.ts'));
const journal=require(path.join(root,'src/features/roaming/journal.ts'));
const run=()=>relay.fetchFromRelays({relays:['relay'],kind:1979,boardTag:'tag'});
const checks=[];
async function check(name,fn){if(process.env.P1_ONLY && !name.includes(process.env.P1_ONLY)) return;try {const metrics=await fn();checks.push({name,pass:true,...metrics});}catch(e){checks.push({name,pass:false,error:e.message});throw e;}}
(async()=>{
 await check('500 known newest; event 501 reachable with descending until',async()=>{
  const all=Array.from({length:501},(_,n)=>wire(n+1,n+1));
  install('normal',all);
  const result=await relay.fetchFromRelays({relays:['relay'],kind:1979,boardTag:'tag',knownIds:new Set(all.slice(1).map(e=>e.id))});
  assert.deepEqual(result.events.map(e=>e.id),['id1']);assert(result.pages>=3);assert.equal(result.skipped,500);
  assert(queries.some(q=>q.filter.until!==undefined));
  return {requests:queries.length,pages:result.pages,wireUnique:501,newEvents:result.events.length};
 });
 await check('resumable bounded deep scan survives module reload and legacy cursor',async()=>{
  const all=Array.from({length:3501},(_,n)=>wire(n+1,n+1));
  install('normal',all);cap.relays=['relay','offline'];
  const first=await service.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed'});
  assert.equal(first.received,3000);
  const scanRecord=JSON.parse(storage.get('roaming/scan-hint-v1/B'));
  assert.equal(scanRecord.positions.relay,501);
  storage.set('roaming/pull-cursor/B',JSON.stringify({lastPullAt:9999999999}));
  const serviceFile=path.join(root,'src/features/roaming/service.ts');
  delete require.cache[require.resolve(serviceFile)];
  const restarted=require(serviceFile);
  const second=await restarted.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed'});
  assert.equal(second.received,501);
  assert.equal((await journal.loadJournal(cap,null)).events.length,3501);
  assert(queries.every(q=>q.filter.since===undefined));
  return {first:3000,afterRestart:501,journal:3501,scanHintPersisted:true};
 });
 await check('incremental remains head-only while full recovers old history',async()=>{
  const history=Array.from({length:501},(_,n)=>wire(n+1,n+1));
  install('normal',history);cap.relays=['relay','offline'];
  await journal.saveJournal(cap.boardId,{epoch:1,seed:null,events:[],pending:[],clock:0,
    wireIds:history.slice(1).map(e=>e.id)});
  const fast=await service.pullRoamingBoard(cap,null,{mode:'incremental',materialize:'if-changed'});
  const fastQueries=queries.length;
  assert.equal(fast.received,0);assert.equal(fastQueries,1);
  const full=await service.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed'});
  assert.equal(full.received,1);assert(queries.length>fastQueries);
  return {incrementalRequests:fastQueries,fullRequests:queries.length-fastQueries,olderReceived:1};
 });
 await check('relay silently caps 100 despite EOSE: next scan continues, never proves coverage',async()=>{
  install('cap100',Array.from({length:201},(_,n)=>wire(n+1,n+1)));cap.relays=['relay','offline'];
  const first=await service.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed'});
  assert.equal(first.received,100);
  const second=await service.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed'});
  assert(second.received>=100);assert.equal((await journal.loadJournal(cap,null)).events.length>=200,true);
  return {first:first.received,second:second.received,coverage:'unproven'};
 });
 await check('invalid oldest frame cannot steer pagination boundary',async()=>{
  install('poison',Array.from({length:502},(_,n)=>wire(n+1,n+1)));
  const result=await run();assert.equal(result.events.length,502);
  assert(!result.events.some(e=>e.id==='id990'));
  return {valid:result.events.length,poisonAccepted:false};
 });
 await check('partial authenticated event and invalid partial event',async()=>{
  install('partial',[wire(1,1),wire(2,2,false)]);
  const result=await run();assert.equal(result.events.length,1);assert.equal(result.events[0].id,'id1');
  assert.equal(result.relayCount,0);assert(result.partialCount>0);assert.equal(result.coverage,'unproven');
  return {accepted:result.events.length,eose:result.relayCount,partial:result.partialCount};
 });
 await check('unavailable relay; independent healthy relay still works',async()=>{
  install('normal',[wire(3,3)]);
  await assert.rejects(relay.fetchFromRelays({relays:['offline'],kind:1979,boardTag:'tag'}));
  const result=await relay.fetchFromRelays({relays:['offline','relay'],kind:1979,boardTag:'tag'});
  assert.equal(result.events.length,1);assert.equal(result.relayCount,1);
  return {delivered:result.events.length};
 });
 await check('duplicate, reordered and timestamp tie',async()=>{
  install('normal',[wire(1,70),wire(2,70),wire(1,70),wire(3,71)]);
  const result=await run();assert.deepEqual(new Set(result.events.map(e=>e.id)),new Set(['id1','id2','id3']));
  assert.equal(result.events.length,3);return {received:4,unique:3};
 });
 await check('forged same-id same-signature same-content timestamp cannot hide genuine copy',async()=>{
  const genuine=wire(91,70);const forged={...genuine,created_at:71,valid:false};
  install('normal',[forged,genuine]);
  const result=await run();assert.equal(result.events.length,1);assert.equal(result.events[0].created_at,70);
  return {valid:1,forgedAccepted:false};
 });
 await check('same timestamp over cap: no coverage claim',async()=>{
  install('normal',Array.from({length:260},(_,i)=>wire(i+1,900)));
  const result=await run();assert.equal(result.events.length,250);assert(result.boundaryTies>0);
  assert.equal(result.coverage,'unproven');return {delivered:250,notProvablyCovered:10,requests:queries.length};
 });
 await check('relay ignoring until: bounded no-progress stop',async()=>{
  install('ignore-until',Array.from({length:500},(_,i)=>wire(i+1,i+1)));
  const result=await run();assert(result.truncated>0);assert(result.pages<=relay.BOARD_MAX_PAGES);
  return {pages:result.pages,truncated:result.truncated};
 });
 await check('partial-only service commits valid event, rejects invalid; does not advance cursor',async()=>{
  install('partial',[wire(1,1),wire(2,2,false)]);
  storage.set('roaming/pull-cursor/B',JSON.stringify({lastPullAt:9999999999}));
  cap.relays=['relay','offline'];
  const result=await service.pullRoamingBoard(cap,null,{mode:'incremental',materialize:'if-changed'});
  assert.equal(result.changed,true);assert.equal(result.received,1);assert.equal(result.relayCount,0);
  const saved=await journal.loadJournal(cap,null);assert.deepEqual(saved.events.map(e=>e.eventId),['id1']);
  assert.equal(storage.get('roaming/pull-cursor/B'),JSON.stringify({lastPullAt:9999999999}));
  assert(queries.every(q=>q.filter.since===undefined));
  return {journalAdded:1,advancedCursor:false};
 });
 await check('restart with old cursor does not suppress late event',async()=>{
  install('normal',[wire(17,17)]);storage.set('roaming/pull-cursor/B',JSON.stringify({lastPullAt:9999999999}));
  const result=await service.pullRoamingBoard(cap,null,{mode:'incremental',materialize:'if-changed'});
  assert.equal(result.received,1);assert.equal(result.changed,true);assert(queries.every(q=>q.filter.since===undefined));
  return {restored:result.received};
 });
 await check('Board/Activity/resume share flight; manual full not dropped',async()=>{
  install('gate',[wire(4,4)]);cap.relays=['relay','offline'];
  const b=service.pullRoamingBoard(cap,{cards:[]},{mode:'full',materialize:'if-changed'});
  const a=service.pullRoamingBoard(cap,null,{mode:'full'});
  const resume=service.pullRoamingBoard(cap,null,{mode:'full'});
  for(let i=0;i<100 && queries.length<1;i++) await Promise.resolve();
  assert.equal(queries.length,1);const pending=[...gated];pending.forEach(fn=>fn());
  const result=await Promise.all([b,a,resume]);assert(result.every(e=>e.received===1));
  assert.equal(queries.length,1);return {requestsBefore:3,requestsAfter:queries.length,received:result.map(x=>x.received)};
 });
 await check('Activity leader plus Board if-changed follower receives materialization',async()=>{
  install('gate',[wire(40,40)]);cap.relays=['relay','offline'];
  const a=service.pullRoamingBoard(cap,null,{mode:'full'});
  const b=service.pullRoamingBoard(cap,{cards:[]},{mode:'full',materialize:'if-changed'});
  for(let i=0;i<100 && queries.length<1;i++) await Promise.resolve();
  assert.equal(queries.length,1);gated.splice(0).forEach(fn=>fn());
  const [,board]=await Promise.all([a,b]);assert.equal(board.changed,true);assert.deepEqual(board.snapshot,{cards:[]});
  return {requests:queries.length,materialized:true};
 });
 await check('different authority context does not share a flight',async()=>{
  install('gate',[wire(41,41)]);cap.relays=['relay','offline'];
  const a=service.pullRoamingBoard(cap,null,{mode:'incremental'});
  const b=service.pullRoamingBoard({...cap,writerPublicKeys:['other']},null,{mode:'incremental'});
  for(let i=0;i<100 && queries.length<2;i++) await Promise.resolve();
  assert.equal(queries.length,2);gated.splice(0).forEach(fn=>fn());await Promise.all([a,b]);
  return {requests:queries.length};
 });
 await check('strong full request runs after weaker in-flight incremental',async()=>{
  install('gate',[wire(5,5)]);
  const weak=service.pullRoamingBoard(cap,null,{mode:'incremental'});
  const strong=service.pullRoamingBoard(cap,null,{mode:'full'});
  for(let i=0;i<100 && queries.length<1;i++) await Promise.resolve();assert.equal(queries.length,1);
  gated.splice(0).forEach(fn=>fn());await weak;
  for(let i=0;i<15 && queries.length<2;i++) await Promise.resolve();
  assert.equal(queries.length,2);gated.splice(0).forEach(fn=>fn());await strong;
  return {requests:queries.length,fullQueued:true};
 });
 await check('trace segments foreground/background/inactive without attributing CPU',async()=>{
  const old=global.performance;let time=0;global.performance={now:()=>time};
  try {
    appState.currentState='active';
    const {PullTrace}=require(path.join(root,'src/shared/debug/pullTrace.ts'));
    const t=new PullTrace('manual','full');
    time=100;appState.currentState='background';lifecycleSubscribers.forEach(fn=>fn('background'));
    time=300;appState.currentState='inactive';lifecycleSubscribers.forEach(fn=>fn('inactive'));
    time=350;t.finish();
    const final=diagnosticRecords.at(-1);
    assert.deepEqual([final.foreground_ms,final.background_ms,final.unknown_ms],[100,200,50]);
    assert.equal(final.elapsed_ms,350);assert.equal(lifecycleSubscribers.length,0);
    return {foreground:100,background:200,unknown:50,elapsed:350};
  } finally {global.performance=old;appState.currentState='active';}
 });
 await check('unfinished request followed by new successful request',async()=>{
  install('partial',[wire(8,8)]);
  const partial=await service.pullRoamingBoard(cap,null,{mode:'full'});assert.equal(partial.received,1);
  const firstWrites=storage.get('roaming/journal-v2/B');
  behavior='normal';queries.length=0;
  const next=await service.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed'});
  assert.equal(next.changed,false);assert.equal(next.received,0);
  assert.equal(storage.get('roaming/journal-v2/B'),firstWrites);
  return {secondJournalRewrite:false,secondReplay:false};
 });
 console.log(JSON.stringify({verdict:'PASS',node:process.version,mode:'controlled-WebSocket-with-TS-source',checks},null,2));
})().catch(err=>{console.error(JSON.stringify({verdict:'FAIL',checks},null,2));console.error(err.stack);process.exitCode=1;});
