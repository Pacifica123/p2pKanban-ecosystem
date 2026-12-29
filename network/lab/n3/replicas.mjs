import legacy from '../../assets/n3.cjs';

// One board and one card. Addresses are fixed to make runs reproducible.
const id = n => '018f22e2-355a-7ba2-8ef0-' + String(n).padStart(12,'0');
const workspaceId=id(1), boardId=id(2), cardId=id(3), past=id(4), old=id(5);
const at='2026-12-30T00:00:00Z';
const column=(key,name,position)=>({id:key,name,position,boardId});
const seed={
  schemaVersion:6,workspaceId,board:{id:boardId,workspaceId,name:'Релизы',boardType:'kanban',
    isArchived:false,createdAt:at,updatedAt:at},
  columns:[column(past,'Прошедшие',1024)],
  cards:[{id:cardId,boardId,columnId:past,title:'v2',description:'',priority:null,position:1024,
    createdAt:at,updatedAt:at,isArchived:false}],
  checklistsByCardId:{[cardId]:[{id:id(6),cardId,title:'Работы',position:1,
    items:[{id:id(7),checklistId:id(6),title:'Готово',position:1,isDone:false}]}]},cachedAt:at
};
const observe = s => {
  const c=s.cards[0];
  if(s.cards.length>1 || (c && c.id!==cardId)) return {invalidCardIds:s.cards.map(x=>x.id)};
  return {columns:[...s.columns].sort((a,b)=>a.position-b.position).map(c=>c.name),card:c?{
    title:c.title,description:c.description,position:c.position,
    column:s.columns.find(x=>x.id===c.columnId)?.name ?? 'DANGLING',
    done:s.checklistsByCardId[cardId]?.[0]?.items?.[0]?.isDone ?? null}:null,comments:[]};
};

// These adapters replay decoded operations, without invoking the optional writer repair path.
function journal(engine, site, cold, saved) {
  const j=saved??{seed:cold?null:structuredClone(seed),epoch:1,events:[],clock:0,pending:[]};
  const state=()=>engine.applyRoamingEvents(j.seed,engine.EMPTY_ROAMING_APPLY_STATE,j.events);
  const ingest=events=>Object.assign(j,legacy.mergeJournal(j,events));
  const next=()=> {
    const n=++j.clock;
    return {protocolVersion:'p2p-kanban-roaming/1',workspaceId,boardId,capabilityEpoch:1,
      replicaId:id(10+site),eventId:id(site*10000+n),replicaSeq:n,logicalClock:n,
      fieldMask:['*'],occurredAt:at};
  };
  return {
    save:()=>j, read:()=>observe(state().snapshot),
    edit(key,value){
      const s=state().snapshot;
      if(key==='add'){
        // Simulate the originating Web database before export.
        j.seed.columns.push(column(old,'Устаревшее',2048));return;
      }
      const e={...next(),operation:'card.put',entityType:'card',entityId:cardId};
      if(key==='delete') ingest([{...e,operation:'card.delete',payload:{}}]);
      else if(key==='tick'){
        const item={...s.checklistsByCardId[cardId][0].items[0],isDone:value};
        ingest([{...e,payload:{checklistDelta:{kind:'checklist_item.put',cardId,
          checklistId:id(6),itemId:id(7),item,fieldMask:['isDone']}}}]);
      } else {
        const change=key==='move'?{columnId:old,position:2048}:{[key]:value};
        ingest([{...e,fieldMask:Object.keys(change),payload:{card:{...s.cards[0],...change}}}]);
      }
    },
    publish(mode){
      const {snapshot,state:s}=state();
      const shot={...next(),entityId:boardId,entityType:'board',operation:'board.snapshot',
        payload:{snapshot,fieldVersions:s.fieldVersions}};
      // Both adapters get the same explicit lifecycle stamp, as in a fresh Web baseline.
      for(const [key,v] of Object.entries(s.tombstones)) shot.payload.fieldVersions[key+':__lifecycle']=v;
      return mode==='snapshot'?[shot]:[shot,...j.events.filter(e=>e.operation!=='board.snapshot')];
    },
    receive:ingest
  };
}

// C is deliberately limited to named columns, one immutable card ID, one item
// and append-only comments. One counter per writer, grow-only card removal.
function stateReplica(site,cold,saved){
  const init={past:true,title:'v2',where:[past,1024],description:'',tick:false};
  const s=saved??{clock:0,fields:cold?{}:Object.fromEntries(
    Object.entries(init).map(([k,value])=>[k,{n:0,site:0,value}]))};
  const val=k=>s.fields[k]?.value;
  return {
    save:()=>s,
    edit(key,value){
      const n=++s.clock;
      if(key==='move'){key='where';value=[old,2048];}
      if(key==='comment') key='comment/'+site+'/'+n;
      s.fields[key]={site,n,value:value??true};
    },
    publish:()=>s.fields,
    receive(packet){
      for(const [key,incoming] of Object.entries(packet)){
        const prior=s.fields[key];
        if(!prior || incoming.n>prior.n || (incoming.n===prior.n && incoming.site>prior.site))
          s.fields[key]=incoming;
        s.clock=Math.max(s.clock,incoming.n);
      }
    },
    read(){
      const columns=[...(val('past')?['Прошедшие']:[]),...(val('add')?['Устаревшее']:[])];
      const where=val('where')?.[0];
      return {columns,card:val('delete')?null:{title:val('title'),description:val('description'),
        position:val('where')?.[1],done:val('tick'),
        column:where===past&&val('past')?'Прошедшие':where===old&&val('add')?'Устаревшее':'DANGLING'},
        comments:Object.keys(s.fields).filter(k=>k.startsWith('comment/')).sort().map(val)};
    }
  };
}
export const models={
  A:{name:'N2',open:(...args)=>journal(legacy.A,...args)},
  B:{name:'Android r104 merge',open:(...args)=>journal(legacy.B,...args)},
  C:{name:'State',open:stateReplica,comments:true}
};
