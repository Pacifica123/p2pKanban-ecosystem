import {models as builtin} from './replicas.mjs';
import {pathToFileURL} from 'node:url';
import {resolve} from 'node:path';
import {isDeepStrictEqual as same} from 'node:util';
import assert from 'node:assert/strict';
import {performance} from 'node:perf_hooks';
const base={title:'v2',description:'',column:'Прошедшие',position:1024,done:false};
const moved={...base,column:'Устаревшее',position:2048};
const all=['Прошедшие','Устаревшее'];
const view=(card=base,columns=['Прошедшие'],comments=[])=>({card,columns,comments});
const local='с телефона';
const cases=[
  {id:'cold',cold:true,pc:[['add'],['move']],want:view(moved,all)},
  {id:'warm',pc:[['add'],['move']],want:view(moved,all)},
  {id:'warm+history',history:true,pc:[['add'],['move']],want:view(moved,all)},
  {id:'delete',pc:[['delete']],want:view(null)},
  {id:'tick',pc:[['tick',true]],want:view({...base,done:true})},
  {id:'parallel',pc:[['title','v3']],phone:[['description',local]],
    want:view({...base,title:'v3',description:local})},
  {id:'parallel+history',history:true,pc:[['title','v3']],phone:[['description',local]],
    want:view({...base,title:'v3',description:local})},
  {id:'tie',history:true,pc:[['title','ПК']],phone:[['title',local]],want:view({...base,title:local})},
  {id:'late',pc:[['title','v3'],['title','v4']],late:true,want:view({...base,title:'v4'})},
  {id:'offline',pc:[['add'],['move'],['tick',true]],phone:[['description',local]],
    want:view({...moved,description:local,done:true},all)},
  {id:'comment',pc:[['add'],['move']],phone:[['comment',local]],comments:true,
    want:view(moved,all,[local])},
];

// The harness controls the schedule and observes domain objects only.
// A packet is opaque. JSON round trips prevent accidental shared state.
function trial(model,test){
  if(test.comments&&!model.comments)return {id:test.id,result:'UNSUPPORTED'};
  const start=performance.now();
  let bytes=0;
  const packet=r=>{
    const wire=JSON.stringify(r.publish(test.history?'history':'snapshot'));
    bytes+=Buffer.byteLength(wire);return wire;
  };
  const duplicate=(r,w)=>{r.receive(JSON.parse(w));r.receive(JSON.parse(w));};
  const restore=(site,disk)=>model.open(site,false,JSON.parse(disk));
  const persist=r=>JSON.stringify(r.save());
  let pc=model.open(1,false);
  let late;
  for(const action of test.pc){
    pc.edit(...action);
    if(test.late&&!late)late=packet(pc);
  }
  const msg=packet(pc),disk=persist(pc);
  pc=null;
  let phone=model.open(2,!!test.cold);
  for(const action of test.phone??[]) phone.edit(...action);
  duplicate(phone,msg);
  if(late) duplicate(phone,late);
  const first=phone.read();
  const reply=packet(phone),saved=persist(phone);
  phone=null;
  pc=restore(1,disk);
  duplicate(pc,reply);
  const afterPC=restore(1,persist(pc)).read();
  const afterPhone=restore(2,saved).read();
  const ok=[first,afterPC,afterPhone].every(s=>same(s,test.want));
  return {id:test.id,result:ok?'PASS':'FAIL',bytes,diskBytes:Buffer.byteLength(saved)+Buffer.byteLength(persist(pc)),
    ms:+(performance.now()-start).toFixed(3),...(!ok&&{expected:test.want,first,afterPC,afterPhone})};
}
// The replacement is scoped to this process. No setup, profile or file is changed.
const option=process.argv.indexOf('--candidate');
const models={...builtin};
if(option!==-1){
  const filename=process.argv[option+1];
  assert.ok(filename && !filename.startsWith('--'),'--candidate requires a trusted local module');
  models.C=(await import(pathToFileURL(resolve(filename)).href)).default;
  assert.ok(models.C?.name && typeof models.C.open==='function','expected default {name,open}');
}
const run=key=>({model:models[key].name,rows:cases.map(t=>trial(models[key],t))});
const rounds=['A','B','C','A'].map(run);
const stable=r=>r.rows.map(({ms,...rest})=>rest);
assert.deepEqual(stable(rounds[0]),stable(rounds[3]),'A changed after switching back');
const [a,b,c]=rounds;
const rows=cases.map(({id},i)=>({case:id,A:a.rows[i].result,B:b.rows[i].result,C:c.rows[i].result}));
if(process.argv.includes('--json'))console.log(JSON.stringify({version:1,rows,rounds},null,2));
else {
  for(const [key,model] of Object.entries(models)) console.log(key,model.name);
  console.table(rows);
}
if(process.argv.includes('--check')){
  // Lock the known limitations of these specific frozen adapters. A FAIL
  // is reported even when expected. A changed baseline needs review.
  const signature=r=>r.rows.map(x=>x.result[0]).join('');
  assert.ok(c.rows.every(x=>x.result==='PASS'));
  assert.equal(signature(a), 'PFFFPFPPFFU');
  assert.equal(signature(b), 'PFFPPFPPFFU');
  console.error('N3 regression OK · known divergences reproduced · A restored');
}
