"""Offline devctl check. Refresh only in an isolated rebuild directory."""
import hashlib
import json
import sys
import ast
from pathlib import Path
root = Path(__file__).resolve().parent
site = root / 'public'
def require(condition, message):
    if not condition:
        raise SystemExit('PWA: ' + message)


def check(update=False, board_only=False):
    for p in root.glob('*.py'):
        ast.parse(p.read_text(encoding='utf-8'))
    assets = sorted(['index.html', 'app.css', 'app.js', 'engine.js', 'icon-192.png',
                     'icon-512.png', 'app.webmanifest', 'NOTICE.txt', 'project-board.json'])
    require(sorted(p.name for p in site.iterdir() if p.name != 'sw.js') == assets, 'unexpected public inventory')
    data = {name: (site / name).read_bytes() for name in assets}
    manifest = json.loads(data['app.webmanifest'])
    require(manifest['display'] == 'standalone' and manifest['start_url'] == './', 'manifest')
    for icon in manifest['icons']:
        b = data[icon['src']]
        require(b[:4] == b'\x89PNG' and int.from_bytes(b[16:20], 'big') == int(icon['sizes'].split('x')[0]), icon['src'])
    board = json.loads(data['project-board.json'])
    require(board['origin']['boardRevision'] >= 87, 'board')
    hashes = {name: hashlib.sha256(body).hexdigest() for name, body in data.items()}
    stamp = hashlib.sha256(json.dumps(hashes).encode()).hexdigest()[:20]
    sw = (root / 'sw.template').read_text(encoding='utf8').replace('__HASH__', stamp).replace('__FILES__', json.dumps(assets))
    if board_only:
        previous = json.loads((root / 'integrity.json').read_bytes())
        old = {name: previous['public/' + name] for name in assets}
        old_stamp = hashlib.sha256(json.dumps(old).encode()).hexdigest()[:20]
        old_sw = (root / 'sw.template').read_text(encoding='utf8').replace('__HASH__', old_stamp).replace('__FILES__', json.dumps(assets))
        require((site / 'sw.js').read_bytes() == old_sw.encode(), 'previous service worker changed')
        require(previous['public/sw.js'] == hashlib.sha256(old_sw.encode()).hexdigest(), 'previous worker hash')
    if update:
        (site / 'sw.js').write_bytes(sw.encode())
    data['sw.js'] = sw.encode() if board_only else (site / 'sw.js').read_bytes()
    require(data['sw.js'] == sw.encode(), 'service worker cache version differs')
    hashes['sw.js'] = hashlib.sha256(data['sw.js']).hexdigest()
    paths = [*root.glob('src/**/*.*'), root / 'package-lock.json', root / 'package.json',
             root / 'build.mjs', root / 'tsconfig.json', root / 'start.py']
    sums = {'public/' + k: v for k, v in hashes.items()}
    sums.update({p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest() for p in paths})
    record = root / 'integrity.json'
    if board_only:
        allowed = {'public/project-board.json', 'public/sw.js'}
        require(sums.keys() == previous.keys() and all(v == previous[k] for k,v in sums.items() if k not in allowed),
                'unrelated changes, rebuild PWA in a disposable copy')
        (site / 'sw.js').write_bytes(data['sw.js'])
    if update or board_only:
        record.write_bytes((json.dumps(sums, sort_keys=True, indent=2) + '\n').encode())
    require(sums == json.loads(record.read_bytes()), 'content mismatch')
    print('PWA OK', stamp, len(sums), 'files')
    return {'/' + name: body for name, body in data.items()}


if __name__=='__main__':check(sys.argv[1:]==['--refresh'],sys.argv[1:]==['--refresh-board'])
