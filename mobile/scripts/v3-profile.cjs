// O1 research harness, not a production patch. Run: node profile.cjs /path/to/mobile --proxy
// Without --proxy uses installed project noble/nostr packages, no mock crypto.
const fs=require('node:fs'), path=require('node:path'), os=require('node:os'), http=require('node:http'), crypto=require('node:crypto'), Module=require('node:module'), assert=require('node:assert/strict');
const {performance}=require('node:perf_hooks');
const root=path.resolve(process.argv[2]||'.'), req=Module.createRequire(path.join(root,'package.json'));
const ts=process.env.V3_TYPESCRIPT_PATH?require(process.env.V3_TYPESCRIPT_PATH):req('typescript');
const proxy=process.argv.includes('--proxy'), n=Number(process.env.O1_REPEATS||20); assert(Number.isInteger(n)&&n>=5);
const fail=()=>{throw Error('Crypto not measured in proxy mode')};
const mem=new Map(), storage={getItem:async k=>mem.get(k)??null,setItem:async(k,v)=>{mem.set(k,v)},removeItem:async k=>{mem.delete(k)}};
const original=Module._load, old=Module._extensions['.ts'];
let journal, relay, codec, budget, theme, model, types, nostr;
try {
 Module._extensions['.ts']=(m,f)=>m._compile(ts.transpileModule(fs.readFileSync(f,'utf8'),{compilerOptions:{module:ts.ModuleKind.CommonJS,target:ts.ScriptTarget.ES2020},fileName:f}).outputText,f);
 Module._load=function(id,p,m){
  if(id==='@react-native-async-storage/async-storage')return {default:storage};
  if(id==='expo-secure-store')return {};
  if(proxy){if(id==='@noble/hashes/utils.js')return {utf8ToBytes:s=>new TextEncoder().encode(s)};if(id==='@noble/ciphers/chacha.js')return {xchacha20poly1305:fail};if(id==='@noble/hashes/hmac.js')return {hmac:fail};if(id==='@noble/hashes/sha2.js')return {sha256:fail};if(id==='nostr-tools/pure')return {finalizeEvent:fail,verifyEvent:()=>true};}
  return original.call(this,id,p,m);
 };
 const load=s=>require(path.join(root,'src',s+'.ts'));
 journal=load('features/roaming/journal'); relay=load('features/roaming/nostrRelay'); codec=load('features/roaming/codec'); budget=load('shared/lib/uiBudget'); theme=load('features/appearance/boardTheme'); model=load('features/localFirst/model');types=load('features/roaming/types'); if(!proxy)nostr=req('nostr-tools/pure');
} finally {Module._load=original;if(old)Module._extensions['.ts']=old;else delete Module._extensions['.ts'];}
const at='2026-07-28T10:00:00.000Z', boardId='board-fixture', workspaceId='workspace-fixture', columnId='column-fixture', cap={boardId,capabilityEpoch:1};
const card=(i,title)=>({id:'c'+i,boardId,columnId,title,priority:null,position:1000*(i+1),isArchived:false,createdAt:at,updatedAt:at});
const seed={schemaVersion:model.LOCAL_SCHEMA_VERSION,workspaceId,board:{id:boardId,workspaceId,name:'Fixture',boardType:'kanban',isArchived:false,createdAt:at,updatedAt:at},appearance:theme.defaultBoardAppearance(boardId),columns:[{id:columnId,boardId,name:'Fixture',position:1000,createdAt:at,updatedAt:at}],cards:Array.from({length:6},(_,i)=>card(i,'seed')),checklistsByCardId:{},checklistsHydratedAt:at,cachedAt:at,lastServerRefreshAt:null};
const event=i=>({protocolVersion:types.ROAMING_PROTOCOL_VERSION,eventId:'e'+i,workspaceId,boardId,capabilityEpoch:1,replicaId:'r',replicaSeq:i+1,logicalClock:i+1,entityType:'card',entityId:'c'+i%6,operation:'card.put',fieldMask:['title'],payload:{card:card(i%6,'synthetic-'+i)},occurredAt:at});
const key=new Uint8Array(32).fill(7), secret=new Uint8Array(32).fill(8), tag=proxy?'fixture-tag':codec.deriveBoardTag(key,boardId), kind=30078;
function wire(e,i){if(proxy)return {id:i.toString(16).padStart(64,'0'),pubkey:'0'.repeat(64),sig:'0'.repeat(128),kind,created_at:1700000000+i,tags:[['d',tag]],content:JSON.stringify(e)};const nonce=new Uint8Array(24);new DataView(nonce.buffer).setUint32(0,i);return relay.createSignedNostrEvent({secretKey:secret,kind,boardTag:tag,createdAt:1700000000+i,content:codec.sealRoamingEvent(e,key,tag,nonce)});}
// Loopback RFC6455 server: handles a single masked REQ from Node WS. Synthetic only, bound to localhost.
function frame(s){const p=Buffer.from(s),h=p.length<126?Buffer.from([129,p.length]):p.length<65536?Buffer.from([129,126,p.length>>8,p.length&255]):Buffer.from([129,127,0,0,0,0,(p.length>>>24)&255,(p.length>>>16)&255,(p.length>>>8)&255,p.length&255]);return Buffer.concat([h,p]);}
let served=[], lastWireBytes=0;
const server=http.createServer(), sockets=new Set();
server.on('upgrade',(r,s,head)=>{sockets.add(s);s.on('close',()=>sockets.delete(s));s.on('error',()=>{});s.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+crypto.createHash('sha1').update(r.headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')+'\r\n\r\n');let b=head,done=false;
 function receive(chunk){if(done)return;b=Buffer.concat([b,chunk]);if(b.length<2)return;let l=b[1]&127,o=2;if(l===126){if(b.length<4)return;l=b.readUInt16BE(2);o=4;}assert(l!==127);if(b.length<o+4+l)return;const mask=b.subarray(o,o+4),p=Buffer.from(b.subarray(o+4,o+4+l));for(let i=0;i<l;i++)p[i]^=mask[i%4];const q=JSON.parse(p.toString());assert.equal(q[0],'REQ');done=true;const filter=q[2]||{};const selected=served.filter(e=>(filter.since===undefined||e.created_at>=filter.since)&&(filter.until===undefined||e.created_at<=filter.until)).sort((a,b)=>b.created_at-a.created_at).slice(0,filter.limit??Infinity);const frames=selected.map(e=>frame(JSON.stringify(['EVENT',q[1],e])));frames.push(frame(JSON.stringify(['EOSE',q[1]])));const all=Buffer.concat(frames);lastWireBytes=all.length;s.write(all);}
 s.on('data',receive);if(head.length){b=Buffer.alloc(0);receive(head);}
});
const rows=[];const timer=async(fn)=>{const a=performance.now(),c=process.cpuUsage();const value=await fn();const cpu=process.cpuUsage(c);return [value,performance.now()-a,(cpu.user+cpu.system)/1000]};
const base=(events,ids)=>({epoch:1,seed,events,pending:[],clock:events.length,wireIds:ids});
async function trial(history,incoming,ws,dir,historyIds){
 served=ws;let r={history:history.length,incoming:incoming.length};let v;[v,r.loopbackFetchMs,r.loopbackCpuMs]=await timer(()=>relay.fetchOne('ws://127.0.0.1:'+server.address().port,{kinds:[kind],'#d':[tag]}));assert.equal(v.length,incoming.length);r.wireBytes=lastWireBytes;
 let decoded=incoming;
 if(!proxy){let verified;[verified,r.verifyMs,r.verifyCpuMs]=await timer(()=>budget.mapInSlices(v,x=>nostr.verifyEvent(x)));assert(verified.every(Boolean));[decoded,r.decryptMs,r.decryptCpuMs]=await timer(()=>budget.mapInSlices(v,x=>codec.openRoamingEvent(x.content,key,tag)));assert.deepEqual(decoded,incoming);}else{r.verifyMs=null;r.decryptMs=null;r.verifyCpuMs=null;r.decryptCpuMs=null;}
 const old=base(history,historyIds); await journal.saveJournal(boardId,old);let j;[j,r.loadParseMockMs]=await timer(()=>journal.loadJournal(cap,seed));
 let ids;[ids,r.knownIdsMs]=await timer(()=>journal.knownWireIds(j));assert.equal(ids.size,historyIds.length);
 [j,r.mergeMs]=await timer(()=>journal.mergeJournal(j,decoded));j.wireIds=[...historyIds,...ws.map(x=>x.id)];assert.equal(j.events.length,history.length+incoming.length);
 let raw;[raw,r.stringifyMs]=await timer(()=>JSON.stringify(j));r.journalBytes=Buffer.byteLength(raw);
 [,r.saveMockMs]=await timer(()=>journal.saveJournal(boardId,j));
 // Disk proxy includes fsync, not Android AsyncStorage.
 [,r.diskProxyMs]=await timer(async()=>{let f=await fs.promises.open(path.join(dir,'journal.json'),'w');try{await f.writeFile(raw);await f.sync();}finally{await f.close();}});
 let projection;[projection,r.replayMs,r.replayCpuMs]=await timer(()=>journal.projectJournal(j));assert.equal(projection.state.seenEventIds.length,j.events.length);for(let i=0;i<6;i++){const last=j.events.filter(e=>e.entityId==='c'+i).at(-1);assert.equal(projection.snapshot.cards[i].title,last?.payload.card.title||'seed');}
 let again;[again,r.recoverSecondMs]=await timer(async()=>journal.projectJournal(await journal.loadJournal(cap,seed)));assert.deepEqual(again,projection);
 // Known IDs across two identical relay replies: real verifyCollected dedup/skip path, no crypto.
 let known;[known,r.twoRelayAllKnownMs]=await timer(()=>relay.fetchFromRelays({relays:[0,1].map(()=> 'ws://127.0.0.1:'+server.address().port),kind,boardTag:tag,knownIds:new Set(ws.map(x=>x.id))}));assert.equal(known.events.length,0);assert.equal(known.skipped,2*ws.length);assert.equal(known.relayCount,2);
 r.renderMs=null;r.androidPersistMs=null;return r;
}
(async()=>{await new Promise(r=>server.listen(0,'127.0.0.1',r));const dir=fs.mkdtempSync(path.join(os.tmpdir(),'o1-'));try{
 for(const [h,k] of [[0,0],[0,50],[0,500],[0,1000],[1000,0],[1000,50]]){const hist=Array.from({length:h},(_,i)=>event(i)),inc=Array.from({length:k},(_,i)=>event(i+h)),ws=inc.map((e,i)=>wire(e,i+h)),historyIds=hist.map((e,i)=>wire(e,i).id);await trial(hist,inc,ws,dir,historyIds);for(let i=0;i<n;i++)rows.push({rep:i+1,...await trial(hist,inc,ws,dir,historyIds)});}
 const q=(a,p)=>a.sort((x,y)=>x-y)[Math.ceil(a.length*p)-1];const summary=[];for(const [h,k] of [[0,0],[0,50],[0,500],[0,1000],[1000,0],[1000,50]]){const group=rows.filter(r=>r.history===h&&r.incoming===k), metrics={};for(const name of Object.keys(group[0]).filter(k=>k.endsWith('Ms'))){const a=group.map(r=>r[name]).filter(x=>x!==null);metrics[name]=a.length?{p50:q([...a],.5),p95:q([...a],.95),max:Math.max(...a)}:null;}summary.push({history:h,incoming:k,n,wireBytes:group[0].wireBytes,journalBytes:group[0].journalBytes,metrics});}
 console.log(JSON.stringify({mode:proxy?'proxy-no-crypto':'real-node-crypto',node:process.version,typescript:ts.version,os:os.platform(),cpu:os.cpus()[0].model,notes:['Loopback includes server framing, socket and JS parse/filter; not WAN.','In-memory AsyncStorage and separate local fsync proxy; no Android native/UI.','For warm zero input actual if-changed skips merge/save/replay; reported costs are forced phase probes, not executed path.','Proxy verification is a zero-cost boolean stub, not cryptographic measurement; no authority/ring, React render, real lifecycle or Android attribution.','CPU = process-wide user+system delta, not JS thread; includes server for loopback.','twoRelayAllKnownMs includes two sockets, parsing, knownIds skip; same endpoint used twice deliberately only in probe.'],summary,rows},null,2));
 }finally{for(const s of sockets)s.destroy();server.close();fs.rmSync(dir,{recursive:true,force:true});}})().catch(e=>{console.error(e);process.exitCode=1;});
