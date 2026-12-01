// Isolated reducer probe, not a transport or cryptographic test.
// Run from mobile/: node scripts/v3-recovery-matrix-probe.cjs [--require-recovered]
// On C1 release tree the strict gate is intentionally RED; do not make it an application gate until recovery contract is implemented.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const Module = require('node:module');
const ts = require(process.env.V3_TYPESCRIPT_PATH || 'typescript');
const originalLoad = Module._load;
const originalTs = require.extensions['.ts'];
const failCrypto = () => { throw new Error('Crypto is outside this reducer probe'); };
let merge, model, theme, types;
try {
  require.extensions['.ts'] = (mod, filename) => mod._compile(ts.transpileModule(fs.readFileSync(filename, 'utf8'), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2020 }, fileName: filename,
  }).outputText, filename);
  Module._load = function (id, parent, main) {
    if (id === '@noble/hashes/utils.js') return { utf8ToBytes: s => new TextEncoder().encode(s) };
    if (id === '@noble/ciphers/chacha.js') return { xchacha20poly1305: failCrypto };
    if (id === '@noble/hashes/hmac.js') return { hmac: failCrypto };
    if (id === '@noble/hashes/sha2.js') return { sha256: failCrypto };
    return originalLoad.call(this, id, parent, main);
  };
  const root = path.resolve(__dirname, '../src/features');
  merge = require(path.join(root, 'roaming/merge.ts'));
  model = require(path.join(root, 'localFirst/model.ts'));
  theme = require(path.join(root, 'appearance/boardTheme.ts'));
  types = require(path.join(root, 'roaming/types.ts'));
} finally {
  Module._load = originalLoad;
  if (originalTs) require.extensions['.ts'] = originalTs; else delete require.extensions['.ts'];
}
const { applyRoamingEvents: apply, EMPTY_ROAMING_APPLY_STATE: empty } = merge;
const workspaceId = '018f22e2-355a-7ba2-8ef0-d7bc788ceec8';
const boardId = '018f22e2-355a-7ba2-8ef0-d7bc788ceec9';
const cardId = '018f22e2-355a-7ba2-8ef0-d7bc788ceeca';
const columnId = '018f22e2-355a-7ba2-8ef0-d7bc788ceecb';
const at = '2026-07-28T10:00:00.000Z';
const card = title => ({id:cardId,boardId,columnId,title,priority:null,position:1000,isArchived:false,createdAt:at,updatedAt:at});
const snap = title => ({schemaVersion:model.LOCAL_SCHEMA_VERSION,workspaceId,board:{id:boardId,workspaceId,name:'Probe',boardType:'kanban',isArchived:false,createdAt:at,updatedAt:at},appearance:theme.defaultBoardAppearance(boardId),columns:[{id:columnId,boardId,name:'Probe',position:1000,createdAt:at,updatedAt:at}],cards:[card(title)],checklistsByCardId:{},checklistsHydratedAt:at,cachedAt:at,lastServerRefreshAt:null});
const event = (id, clock, entityType, entityId, operation, fieldMask, payload, replicaId='replica-a') => ({protocolVersion:types.ROAMING_PROTOCOL_VERSION,eventId:id,workspaceId,boardId,capabilityEpoch:1,replicaId,replicaSeq:clock,logicalClock:clock,entityType,entityId,operation,fieldMask,payload,occurredAt:at});
const stamp = e => ({logicalClock:e.logicalClock,replicaId:e.replicaId,eventId:e.eventId});
const D = event('delta-title',2,'card',cardId,'card.put',['title'],{card:card('B')});
const S0 = event('snapshot-0',1,'board',boardId,'board.snapshot',['*'],{snapshot:snap('Snapshot card')});
const S1 = event('snapshot-1',3,'board',boardId,'board.snapshot',['*'],{snapshot:snap('B'),fieldVersions:{[cardId+':title']:stamp(D)}});
const L = event('local-title',4,'card',cardId,'card.put',['title'],{card:card('Local')},'replica-local');
const seed = () => apply(null,empty,[S0]);
const stale = () => { const s=seed(); return apply(s.snapshot,s.state,[S1]); };
const withDelta = () => { const s=seed(); return apply(s.snapshot,s.state,[D,S1]); };
const local = () => { const s=seed(); const l=apply(s.snapshot,s.state,[L]); return apply(l.snapshot,l.state,[S1]); };
const title = r => r.snapshot?.cards[0]?.title;
const rows = {clean:title(apply(null,empty,[S1])),stale:title(stale()),withDelta:title(withDelta()),localApplied:title(local())};
// A-level assertions against the real reducer. No transport/authorization,
// no AsyncStorage, no claim of full application queue or restart acceptance.
const checks = [];
function check(name, observed, expected) {
  let pass = true;
  try { assert.deepEqual(observed, expected); } catch { pass = false; }
  checks.push({name, pass, observed, expected});
}
const advance = (s, ...events) => apply(s.snapshot, s.state, events);
const fresh = (...events) => apply(null, empty, events);
const key = (field) => `${cardId}:${field}`;
const v = r => r.state.fieldVersions[key('title')];
const card0 = r => r.snapshot?.cards.find(c => c.id === cardId);
const sv = (id, clock, body, fieldVersions) => event(id, clock, 'board', boardId, 'board.snapshot', ['*'], {snapshot:body,fieldVersions});
const put = (id,clock,fields,body) => event(id,clock,'card',cardId,'card.put',fields,{card:body});
const del = (id,clock) => event(id,clock,'card',cardId,'card.delete',['__lifecycle'],{});
const withoutCard = {...snap('unused'),cards:[]};
const titleOnly = (r) => ({title:title(r),stamp:v(r)});
const B = {title:'B',stamp:stamp(D)};
const Local = {title:'Local',stamp:stamp(L)};
check('S1 clean', rows.clean, 'B');
check('S0 + S1 without D', rows.stale, 'B');
check('S0 + D + S1', rows.withDelta, 'B');
check('S0 + L + S1', rows.localApplied, 'Local');
check('recovered original stamp, not envelope', titleOnly(stale()), B);
check('clean original stamp', titleOnly(fresh(S1)), B);
check('raw cached HTTP seed + S1', titleOnly(apply(snap('Snapshot card'),empty,[S1])), B);
check('newer local stamp preserved', titleOnly(local()), Local);
check('same event replay', titleOnly(advance(stale(),S1)), B);
check('stale delta after S1', titleOnly(advance(stale(),put('late-old',1,['title'],card('old')))), B);
check('older snapshot after S1', titleOnly(advance(stale(),sv('old-source',999,snap('old'),{[key('title')]:stamp(S0)}))), B);
check('legacy snapshot has no authority over cached title', titleOnly(advance(stale(),sv('legacy',999,snap('old'),{}))), B);
check('legacy seed does not fabricate stamp from high envelope clock', titleOnly(advance(fresh(sv('legacy-high',900,snap('old'),{})),S1)), B);
check('clean uncovered title has no invented version', v(fresh(S0)), undefined);
check('higher envelope cannot beat newer local field stamp',titleOnly(advance(advance(seed(),L),{...S1,eventId:'high-envelope',logicalClock:999})),Local);
const invalid = [{logicalClock:999,replicaId:'r'}, {logicalClock:-1,replicaId:'r',eventId:'x'}, {logicalClock:1.5,replicaId:'r',eventId:'x'}, null];
for (let i=0;i<invalid.length;i++) check(`invalid stamp ${i} not evidence`,titleOnly(advance(stale(),sv('bad'+i,999,snap('wrong'),{[key('title')]:invalid[i]}))),B);
const noTitle = snap('wrong'); delete noTitle.cards[0].title;
check('stamp without corresponding value not coverage',titleOnly(advance(stale(),sv('missing-value',999,noTitle,{[key('title')]:stamp(L)}))),B);
const sameValue = sv('same-value',999,snap('B'),{[key('title')]:{...stamp(L),eventId:'same-value-source'}});
const sameValueState=advance(stale(),sameValue);
check('equal value advances original version',v(sameValueState),sameValue.payload.fieldVersions[key('title')]);
check('older D cannot revert equal-value advancement',title(advance(sameValueState,put('old-after-same',3,['title'],card('old')))),'B');
const desc = put('local-description',4,['description'],{...card('irrelevant'),description:'local description'});
const two = advance(advance(seed(),desc),sv('two-fields',80,{...snap('B'),cards:[{...card('B'),description:'old description',priority:'high'}]},{[key('title')]:stamp(D),[key('description')]:stamp(D),[key('priority')]:stamp(D)}));
check('independent fields / preserve local description / recover priority',{title:title(two),description:card0(two).description,priority:card0(two).priority,descStamp:two.state.fieldVersions[key('description')]},{title:'B',description:'local description',priority:'high',descStamp:stamp(desc)});
const cleared=advance(two,sv('clear-description',81,{...snap('ignored'),cards:[{...card('ignored'),description:null}]},{[key('description')]:{logicalClock:5,replicaId:'r',eventId:'clear'}}));
check('explicit null is a value',card0(cleared).description,null);
const tie=put('same-clock-z',2,['title'],card('Z'));tie.replicaId='replica-z';
check('tie by replica ID, incoming snapshot loses',titleOnly(advance(advance(seed(),tie),S1)),{title:'Z',stamp:stamp(tie)});
const orderings=[[S0,D,S1],[S0,S1,D],[D,S0,S1],[D,S1,S0],[S1,S0,D],[S1,D,S0]];
for (let i=0;i<orderings.length;i++) check(`batch permutation ${i}`,titleOnly(fresh(...orderings[i])),B);
for (const events of [[D,S1],[S1,D]]) check(`separate pulls ${events.map(e=>e.eventId).join(' -> ')}`,titleOnly(events.reduce((s,e)=>advance(s,e),seed())),B);
const deletion=del('delete-card',5), death=stamp(deletion);
const deletionSnapshot=sv('snapshot-deletion',6,withoutCard,{[key('__lifecycle')]:death});
const plainAbsence=sv('snapshot-absent',6,withoutCard,{});
const alive = r => Boolean(card0(r));
const deletedState=r=>({alive:alive(r),tomb:r.state.tombstones[cardId],lifecycle:r.state.fieldVersions[key('__lifecycle')]});
const Deleted={alive:false,tomb:death,lifecycle:death};
check('absence without lifecycle is not delete',titleOnly(advance(stale(),plainAbsence)),B);
check('missing D-delete recovered from cached S1',deletedState(advance(stale(),deletionSnapshot)),Deleted);
check('clean deletion-only snapshot',deletedState(fresh(deletionSnapshot)),Deleted);
check('delete wins newer local card field (roaming/1 card delete-wins)',deletedState(advance(advance(seed(),put('local-very-new',99,['title'],card('local'))),deletionSnapshot)),Deleted);
check('no resurrection by later stale full snapshot',deletedState(advance(advance(stale(),deletionSnapshot),{...S1,eventId:'stale-full',logicalClock:999})),Deleted);
check('unknown tombstone then old create / higher clock put',deletedState(advance(fresh(deletionSnapshot),{...D,eventId:'later-put',logicalClock:999,fieldMask:['*']})),Deleted);
check('direct delete publishes original lifecycle evidence',deletedState(advance(stale(),deletion)),Deleted);
check('older deletion snapshot does not lower tombstone',deletedState(advance(advance(stale(),deletion),sv('older-deletion',100,withoutCard,{[key('__lifecycle')]:stamp(del('old-delete',3))}))),Deleted);
check('delete stamp without matching absence does not infer a new deletion',alive(advance(stale(),sv('contradictory-life',7,snap('B'),{[key('__lifecycle')]:death}))),true);
check('invalid deletion stamp is not evidence',alive(advance(stale(),sv('bad-deletion',6,withoutCard,{[key('__lifecycle')]:{logicalClock:5}}))),true);
const foreign={...S1,eventId:'foreign',boardId:'foreign',entityId:'foreign',payload:{snapshot:{...snap('wrong'),board:{...snap('wrong').board,id:'foreign'}},fieldVersions:{[key('title')]:stamp(L)}}};
check('foreign board snapshot does not mutate cached title',titleOnly(advance(stale(),foreign)),B);
// Known child tombstone with missing delete delta. This is existing functionality;
// the unseen-child tombstone counterexample below is intentionally not a gate.
const listId='list-o4',itemId='item-o4';
const item={id:itemId,checklistId:listId,title:'item',position:1,isDone:false,createdAt:at,updatedAt:at};
const list={id:listId,cardId,title:'list',position:1,items:[item],createdAt:at,updatedAt:at};
const withList={...snap('B'),checklistsByCardId:{[cardId]:[list]}};
const noItem={...withList,checklistsByCardId:{[cardId]:[{...list,items:[]}]}};
const itemDeath={logicalClock:30,replicaId:'replica-b',eventId:'delete-item'};
const itemDeletion=sv('item-deletion',8,noItem,{[itemId+':checklist_item.__lifecycle']:itemDeath});
const repairedItem=apply(withList,empty,[itemDeletion]);
check('cached item tombstone existing item',{items:repairedItem.snapshot.checklistsByCardId[cardId][0].items,stamp:repairedItem.state.checklistItemTombstones[itemId]},{items:[],stamp:itemDeath});
const checklistDeath=sv('list-deletion',8,{...withList,checklistsByCardId:{[cardId]:[]}},{[listId+':checklist.__lifecycle']:itemDeath});
const repairedList=apply(withList,empty,[checklistDeath]);
check('cached checklist tombstone existing list',{lists:repairedList.snapshot.checklistsByCardId[cardId],stamp:repairedList.state.checklistTombstones[listId]},{lists:[],stamp:itemDeath});
// Explicitly separate unresolved counterexamples from the narrow gate.
const nextColumn='018f22e2-355a-7ba2-8ef0-d7bc788ceacc';
const moveSeed={...snap('B'),columns:[...snap('B').columns,{...snap('B').columns[0],id:nextColumn,name:'Next'}]};
const move=put('move',10,['columnId','position'],{...card('B'),columnId:nextColumn,position:2000});
const moveBaseline=sv('move-recovery',11,{...moveSeed,cards:[move.payload.card]},{[key('columnId')]:stamp(move),[key('position')]:stamp(move)});
const placement=r=>({columnId:card0(r).columnId,position:card0(r).position});
check('move delta (both columns installed)',placement(apply(moveSeed,empty,[move])),{columnId:nextColumn,position:2000});
const gaps = [];
function gap(name, observed, target) { gaps.push({name,observed,target,met:JSON.stringify(observed)===JSON.stringify(target)}); }
gap('cached move from snapshot without delta',placement(apply(moveSeed,empty,[moveBaseline])),{columnId:nextColumn,position:2000});
const unseenChild=apply(noItem,empty,[itemDeletion]);
const itemPut=event('old-child-create',20,'card',cardId,'card.put',['checklists'],{checklistDelta:{kind:'checklist_item.put',cardId,checklistId:listId,itemId,fieldMask:['*'],item}});
gap('unseen item tombstone then older create',advance(unseenChild,itemPut).snapshot.checklistsByCardId[cardId][0].items.length,0);
const inconsistent=sv('same-stamp-different-value',50,snap('wrong'),{[key('title')]:stamp(D)});
gap('conflicting values with identical stamp, arrival dependence', [title(advance(stale(),inconsistent)),title(advance(advance(seed(),inconsistent),S1))],['B','B']);
const wrongEpoch={...D,eventId:'wrong-epoch',capabilityEpoch:2,logicalClock:100,payload:{card:card('wrong epoch')}};
gap('admission bypass: reducer alone cannot check epoch',title(advance(stale(),wrongEpoch)),'B');
const fails=checks.filter(c=>!c.pass);
console.log(JSON.stringify({observed:rows,expected:{clean:'B',stale:'B',withDelta:'B',localApplied:'Local'},recovery:fails.length?'FAIL':'PASS',gate:{passed:checks.length-fails.length,total:checks.length,checks},openCounterexamples:gaps},null,2));
if (process.argv.includes('--require-recovered')) assert.equal(fails.length,0, fails.map(c=>c.name).join('\n'));
