// A-level probe: real relay/service/journal/trace + fake WebSocket, storage, crypto, reducer.
// This does not test cryptography, React/Android, or reducer correctness.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Module = require('node:module');
let ts;
try { ts=require(process.env.V3_TYPESCRIPT_PATH || 'typescript'); }
catch {const {execFileSync}=require('node:child_process');ts=require(path.join(execFileSync('npm',['root','-g'],{encoding:'utf8'}).trim(),'typescript'));}
const root = path.resolve(process.argv[2] || path.join(__dirname,'..'));
const originalLoad = Module._load;
const store = new Map();
const empty = {seenEventIds:[],fieldVersions:{},tombstones:{},checklistTombstones:{},checklistItemTombstones:{},lastRelayPullAt:0};
const snapshot = {cards:[{id:'PRIVATE_CARD_ID',title:'PRIVATE_CARD_TITLE'}]};
const cap = {formatVersion:1,protocolVersion:'p2p-kanban-roaming/1',workspaceId:'PRIVATE_WORKSPACE',boardId:'PRIVATE_BOARD',boardTag:'PRIVATE_TAG',boardKey:'PRIVATE_KEY',capabilityEpoch:1,relays:['wss://private-eose','wss://private-partial','wss://private-fail'],eventKind:1979,minimumRelayAcks:2,writerPublicKeys:['PRIVATE_WRITER'.toLowerCase()]};
const events = new Map();
const wire = (id, opts={}) => {
  const event = {eventId:opts.eventId || id,workspaceId:cap.workspaceId,boardId:opts.boardId || cap.boardId,capabilityEpoch:1,logicalClock:1,payload:{snapshot},operation:'board.snapshot'};
  events.set(id,event);
  return {id,kind:1979,tags:[['d',cap.boardTag]],content:id,sig:id,pubkey:opts.pubkey || cap.writerPublicKeys[0],created_at:1};
};
const good = wire('PRIVATE_GOOD'), known = wire('PRIVATE_KNOWN'), partial = wire('PRIVATE_PARTIAL'), invalid = wire('PRIVATE_INVALID'), decrypt = wire('PRIVATE_DECRYPT'), scope = wire('PRIVATE_SCOPE',{boardId:'wrong'}), auth = wire('PRIVATE_AUTH',{pubkey:'stranger'});
let failAll = false;
const realTimeout = global.setTimeout;
// Preserve timers' relative order; no wall-clock claims from this accelerated fixture.
global.setTimeout = (fn, delay, ...args) => realTimeout(fn, delay === 8000 ? 8 : delay === 10000 ? 10 : delay === 30000 ? 30 : delay, ...args);
class Socket {
  constructor(url) { this.url=url; queueMicrotask(() => failAll || url.endsWith('fail') ? this.onerror?.() : this.onopen?.()); }
  send(raw) {
    const [type, sub] = JSON.parse(raw);
    if(type !== 'REQ') return;
    queueMicrotask(() => {
      const items = this.url.endsWith('partial') ? [partial] : [known,good,good,invalid,decrypt,scope,auth];
      for(const item of items) this.onmessage?.({data:JSON.stringify(['EVENT',sub,item])});
      if(!this.url.endsWith('partial')) this.onmessage?.({data:JSON.stringify(['EOSE',sub])});
    });
  }
  close() { this.onclose?.(); }
}
global.WebSocket=Socket;
require.extensions['.ts']=(mod,filename)=>{
  const r=ts.transpileModule(fs.readFileSync(filename,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020,esModuleInterop:true},fileName:filename,reportDiagnostics:true});
  assert.equal((r.diagnostics||[]).filter(d=>d.category===ts.DiagnosticCategory.Error).length,0,filename);
  mod._compile(r.outputText,filename);
};
Module._load=function(id,parent,main){
  if(id==='react-native') return {AppState:{currentState:'active'}};
  if(id==='nostr-tools/pure') return {verifyEvent:e=>e.id!==invalid.id};
  if(id==='expo-crypto') return {};
  if(id==='@react-native-async-storage/async-storage') return {getItem:async k=>store.get(k)??null,setItem:async(k,v)=>{store.set(k,v);}};
  if(id==='../../shared/storage/storage') return {sessionStorageKey:k=>k};
  if(id==='./codec') return {decodeBoardKey:()=>new Uint8Array(32),deriveBoardTag:()=>cap.boardTag,openRoamingEvent:c=>{if(c===decrypt.id)throw Error('PRIVATE_DECRYPT_ERROR');return events.get(c);}};
  if(id==='./merge') return {EMPTY_ROAMING_APPLY_STATE:empty,applyRoamingEvents:(_seed,state,items)=>({snapshot,state,applied:items.length})};
  if(['./activity','../deviceLink/protocol','../localFirst/model','./storage'].includes(id))return {};
  if(id==='../ring/writers') return {ringWriters:async()=>new Set()};
  return originalLoad.call(this,id,parent,main);
};
(async()=>{
  const service=require(path.join(root,'src/features/roaming/service.ts'));
  const journal=require(path.join(root,'src/shared/errorReport/journal.ts'));
  const replica=require(path.join(root,'src/features/roaming/journal.ts'));
  const traceFile=path.join(root,'src/shared/debug/pullTrace.ts');
  const patched=fs.existsSync(traceFile);
  assert(patched, "integrated pullTrace.ts must exist");
  const records=()=>journal.journalEntries().filter(e=>e.source==='pull').map(e=>JSON.parse(e.clean.split(' pull: ')[1]));
  await replica.saveJournal(cap.boardId,{epoch:1,seed:null,events:[],pending:[],clock:0,wireIds:[known.id]});
  journal.setJournalDebugMode(true);
  const result=await service.pullRoamingBoard(cap,null,{mode:'full',materialize:'if-changed',trigger:'r0'});
  assert.equal(result.received,2); assert.equal(result.applied,2); assert.equal(result.relayCount,1); assert.equal(result.changed,true);
  const saved=await replica.loadJournal(cap,null);
  assert.deepEqual(new Set(saved.events.map(e=>e.eventId)),new Set([good.id,partial.id]));
  assert.deepEqual(saved.rejectedWireIds,[decrypt.id,scope.id]);
  const example=records();
  const example_lines=journal.journalEntries().filter(e=>e.source==='pull').map(e=>e.clean);
  if(patched){
    const at=(phase,edge)=>example.find(r=>r.phase===phase&&r.edge===edge);
    assert.equal(new Set(example.map(r=>r.attempt_id)).size,1);
    assert.deepEqual(example.map(r=>r.seq),example.map((_,i)=>i+1));
    assert.equal(at('fetch','end').outcome,'partial');
    assert.equal(at('fetch','end').counts.coverage_unproven,1);
    assert.deepEqual(at('fetch','end').counts,{relays:3,eose:1,failed:1,partial:1,pages:2,boundary_ties:0,truncated:0,coverage_unproven:1});
    const relay=example.find(r=>r.phase==='relay'&&r.outcome==='quiet_timeout');
    assert.equal(relay.counts.matched,1);assert.equal(relay.counts.discarded,0);assert.equal(relay.counts.partial,1);
    assert.deepEqual(at('verify','end').counts,{known_skipped:1,candidate_ids:6,verified:5,invalid_ids:1});
    assert.deepEqual(at('decode_authority','end').counts,{verified:5,decrypt_failed:1,scope_failed:1,authority_failed:1,accepted:2});
    assert.equal(at('journal_merge','end').counts.journal_added,2);
    assert.equal(at('attempt','end').outcome,'ok');
    assert(!JSON.stringify(example).includes('PRIVATE_')); assert(!JSON.stringify(example).includes('wss://'));
    // Real debug exporter must preserve machine-readable JSON.
    const exporter=require(path.join(root,'src/shared/debug/export.ts'));
    const exported=exporter.renderDebugJournal({software:{direction:'mobile',version:'2.1.0',build:'31',commit:'f2b4804'},platform:null,exportedAt:new Date().toISOString(),lines:journal.journalLines(),debugMode:true});
    assert.deepEqual(exported.text.split('\n').filter(l=>l.includes(' debug pull: ')).map(l=>JSON.parse(l.split(' pull: ')[1])),example);
    journal.resetJournalForTests(); journal.setJournalDebugMode(true);
    const next=await service.pullRoamingBoard(cap,null,{mode:'incremental',materialize:'if-changed'});
    assert.equal(next.changed,false);assert.equal(next.applied,0);
    assert(records().some(r=>r.phase==='replay'&&r.outcome==='skipped'));
    journal.resetJournalForTests(); journal.setJournalDebugMode(true); failAll=true;
    await assert.rejects(service.pullRoamingBoard(cap,null,{mode:'full'}));
    assert(records().some(r=>r.phase==='attempt'&&r.outcome==='error'));
    failAll=false; journal.resetJournalForTests(); journal.setJournalDebugMode(true);
    const controller=new AbortController();controller.abort();
    await assert.rejects(service.pullRoamingBoard(cap,null,{signal:controller.signal}));
    assert(records().some(r=>r.phase==='attempt'&&r.outcome==='canceled'));
    journal.resetJournalForTests();
    await service.pullRoamingBoard(cap,null,{materialize:'if-changed'});
    assert.equal(records().length,0);
  }
  console.log(JSON.stringify({patched,checks:patched?'PASS: partial, counts, no secret, export, unchanged, all fail, cancellation, debug off':'PASS: baseline semantics',result:{received:result.received,applied:result.applied,relayCount:result.relayCount,changed:result.changed,journalEvents:saved.events.length,rejected:saved.rejectedWireIds.length},example,example_lines},null,2));
})().catch(error=>{console.error(error);process.exitCode=1;}).finally(()=>{global.setTimeout=realTimeout;});
