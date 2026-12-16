"""Offline devctl check. Refresh only in an isolated rebuild directory."""
import hashlib
import json
import sys
import ast
from pathlib import Path
root = Path(__file__).resolve().parent
site = root / 'public'
def sha(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()
def check(update=False):
    for p in root.glob('*.py'):
        ast.parse(p.read_text(encoding='utf-8'))
    manifest = json.loads((site/'app.webmanifest').read_bytes())
    assert manifest['display']=='standalone' and manifest['start_url']=='./'
    for icon in manifest['icons']:
        b=(site/icon['src']).read_bytes()
        assert b[:4]==b'\x89PNG' and int.from_bytes(b[16:20],'big')==int(icon['sizes'].split('x')[0])
    board=json.loads((site/'project-board.json').read_bytes())
    assert board['origin']['boardRevision']>=87
    assets=sorted(['index.html','app.css','app.js','engine.js','icon-192.png','icon-512.png','app.webmanifest','NOTICE.txt','project-board.json'])
    assert sorted(p.name for p in site.iterdir() if p.name!='sw.js')==assets
    hashes={f:sha(site/f) for f in assets}
    stamp=hashlib.sha256(json.dumps(hashes).encode()).hexdigest()[:20]
    sw=(root/'sw.template').read_text(encoding='utf8').replace('__HASH__',stamp).replace('__FILES__',json.dumps(assets))
    if update:
        (site/'sw.js').write_bytes(sw.encode())
    assert (site/'sw.js').read_text(encoding='utf8')==sw,'service worker cache version differs'
    paths=[*site.iterdir(),*root.glob('src/**/*.*'),root/'package-lock.json',root/'package.json',root/'build.mjs',root/'tsconfig.json',root/'start.py']
    sums={p.relative_to(root).as_posix():sha(p) for p in sorted(paths)}
    record=root/'integrity.json'
    if update:record.write_bytes((json.dumps(sums,indent=2)+'\n').encode())
    assert sums==json.loads(record.read_bytes()),'PWA content mismatch'
    print('PWA OK',stamp,len(sums),'files')
if __name__=='__main__':check(sys.argv[1:]==['--refresh'])
