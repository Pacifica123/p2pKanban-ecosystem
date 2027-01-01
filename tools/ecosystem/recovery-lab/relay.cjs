const {WebSocketServer}=require(process.cwd()+'/node_modules/ws');
const fs=require('fs');
for (const port of [17391,17392]) {
 const events=new Map();
 const server=new WebSocketServer({host:'127.0.0.1',port});
 server.on('connection',ws=>ws.on('message',raw=>{
   const [action,value,f]=JSON.parse(raw);
   const send=a=>ws.send(JSON.stringify(a));
   if(action==='EVENT'){
      if(port===17392 && fs.existsSync(process.env.LAB_CASE+'.reject')) {
        send(['OK',value.id,false,'blocked: private rejection text']); return;
      }
      if(port===17392 && value.tags.some(t=>t[0]==='d'&&t[1].endsWith('.r1')) &&
         fs.existsSync(process.env.LAB_CASE+'.hold')){
        fs.writeFileSync(process.env.LAB_CASE+'.waiting','');
        const timer=setInterval(()=>{
          if(fs.existsSync(process.env.LAB_CASE+'.hold') && ws.readyState===1)return;
          clearInterval(timer);
          if(ws.readyState===1){events.set(value.id,value);send(['OK',value.id,true,'']);}
        },25);
        return;
      }
      events.set(value.id,value);send(['OK',value.id,true,'']);console.log(port,'store',value.content.length);
   }
   if(action==='REQ'){
    let list=[...events.values()].reverse().filter(e=>(!f.authors||f.authors.includes(e.pubkey))&&(!f.ids||f.ids.includes(e.id))&&(!f.kinds||f.kinds.includes(e.kind))&&(!f['#d']||e.tags.some(t=>t[0]==='d'&&f['#d'].includes(t[1]))));
    if(fs.existsSync(process.env.LAB_CASE+'.gap') && f.ids)list=list.filter(e=>e.id!==f.ids[0]);
    if(fs.existsSync(process.env.LAB_CASE+'.forge') && f.ids)list=list.map(e=>({...e,content:'tampered'}));
    if(f.ids)list=list.filter((_,i)=>i%2===port%2);
    console.log(port,'REQ',f.ids?.length||0,list.length);
    for(const ev of list.slice(0,f.limit||100))send(['EVENT',value,ev]);
    send(['EOSE',value]);
   }
 }));
}
