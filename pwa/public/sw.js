const CACHE='p2pk-'+encodeURIComponent(self.registration.scope)+'-',VERSION=CACHE+'21ea140cf283aa9d56b1';
const files=["NOTICE.txt", "app.css", "app.js", "app.webmanifest", "engine.js", "icon-192.png", "icon-512.png", "index.html", "project-board.json"];
self.addEventListener('install',e=>e.waitUntil((async()=>{
  const cache=await caches.open(VERSION);
  await cache.addAll(files.map(f=>new Request(new URL(f,self.registration.scope),{cache:'reload'})));
})()));
self.addEventListener('activate',e=>e.waitUntil((async()=>{
  for(const name of await caches.keys())if(name.startsWith(CACHE)&&name!==VERSION)await caches.delete(name);
  await self.clients.claim();
})()));
self.addEventListener('fetch',e=>{
  const u=new URL(e.request.url);
  if(e.request.method!=='GET'||!u.href.startsWith(self.registration.scope))return;
  u.search='';u.hash='';
  const f=u.href.slice(self.registration.scope.length)||'index.html';
  if(!files.includes(f))return;
  e.respondWith(caches.open(VERSION).then(async c=>await c.match(new URL(f,self.registration.scope))||fetch(e.request)));
});
