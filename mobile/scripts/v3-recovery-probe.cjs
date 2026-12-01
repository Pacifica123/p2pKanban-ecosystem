// Isolated reducer probe, not a transport or cryptographic test.
// Run from mobile/: node scripts/v3-recovery-probe.cjs [--require-recovered]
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
assert.equal(rows.clean,'B'); assert.equal(rows.withDelta,'B'); assert.equal(rows.localApplied,'Local');
console.log(JSON.stringify({observed:rows,expected:{clean:'B',stale:'B',withDelta:'B',localApplied:'Local'},recovery:rows.stale==='B'?'PASS':'FAIL'},null,2));
if (process.argv.includes('--require-recovered')) assert.equal(rows.stale,'B');
