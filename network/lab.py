"""Network N2. Local, in-memory allowlist. No installed clients required."""
import argparse, base64, hashlib, json, webbrowser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parent
LAB = ROOT / 'lab'
VARIANTS = ('assets', 'baseline')
def digest(data):
    return hashlib.sha256(data).hexdigest()

def page(served):
    payload = {'served': served}
    for v in VARIANTS:
        suite = (ROOT / v / 'suite.js').read_bytes()
        payload[v] = dict(sha256=digest(suite), engine=digest((ROOT/v/'engine.js').read_bytes()),
                          js=base64.b64encode(suite).decode('ascii'))
    template = (LAB/'index.html').read_text('utf8')
    source = template.replace('__NETWORK_PAYLOAD__', json.dumps(payload)).replace('/*NETWORK_UI*/', (LAB/'ui.js').read_text('utf8'))
    notice = (ROOT/'assets/NOTICE.txt').read_text('utf8').replace('--','- -')
    return (source+'\n<!--\n'+notice+'\n-->\n').encode()

def study():
    js=(ROOT/'assets/study.js').read_bytes()
    proxy=(LAB/'proxy.js').read_text('utf8')
    data={'proxy':proxy,'sha':digest(js+proxy.encode())}
    for v in VARIANTS:
        worker=(ROOT/v/('n1.js' if v=='baseline' else 'engine.js')).read_bytes()
        data[v]=dict(sha=digest(worker),code=base64.b64encode(worker).decode())
    template=(LAB/'study.html').read_text('utf8')
    html=template.replace('__STUDY__',json.dumps(data)).replace('/*STUDY_CODE*/',js.decode().replace('</script','<\\/script'))
    return (html+'\n<!--'+(ROOT/'assets/NOTICE.txt').read_text('utf8').replace('--','- -')+'-->').encode()

def field():
    js=(ROOT/'assets/field.js').read_bytes()
    template=(LAB/'field.html').read_text('utf8')
    html=template.replace('__FIELD_SHA__',digest(js)).replace('/*FIELD_CODE*/',js.decode().replace('</script','<\\/script'))
    return (html+'\n<!--'+(ROOT/'assets/FIELD-NOTICE.txt').read_text('utf8').replace('--','- -')+'-->').encode()

def routes():
    files = {'/': ('text/html', page(True)), '/study': ('text/html', study()), '/field': ('text/html',field())}
    shell = LAB/'shell'
    index = (shell/'index.html').read_text('utf8').replace(' wss:;', ';')
    index = index.replace('<script defer', '<script defer src="./bridge.js"></script><script defer')
    index = index.replace('<link rel="manifest" href="./app.webmanifest" />', '')
    init = b"""
const openLabDB = indexedDB.open.bind(indexedDB)
const dbName='network.n0.'+crypto.randomUUID()
postMessage({lab:'db',value:dbName})
indexedDB.open = (name,version)=>openLabDB(dbName,version)
importScripts('./peer.js','./worker.js')
"""
    for v in VARIANTS:
        path = '/'+v+'/shell/'
        data = {
            '': ('text/html',index.encode()),
            'app.js': ('text/javascript',(shell/'app.js').read_bytes()),
            'app.css': ('text/css',(shell/'app.css').read_bytes()),
            'icon-192.png': ('image/png',(shell/'icon-192.png').read_bytes()),
            'project-board.json': ('application/json',(ROOT/'board.json').read_bytes()),
            'engine.js': ('text/javascript',init),
            'worker.js': ('text/javascript',(ROOT/v/'engine.js').read_bytes()),
            'peer.js': ('text/javascript',(ROOT/'assets/peer.js').read_bytes()),
            'bridge.js': ('text/javascript',(LAB/'bridge.js').read_bytes()),
            'sw.js': ('text/javascript',b"self.addEventListener('activate',e=>e.waitUntil(self.registration.unregister()))")
        }
        files.update({path+k:row for k,row in data.items()})
    return files

class Handler(BaseHTTPRequestHandler):
    def log_message(self,*a):
        pass
    def allowed(self):
        return self.headers.get('Host') == self.server.host
    def reply(self,mime,body):
        self.send_response(200)
        self.send_header('Content-Type',mime)
        self.send_header('Content-Length',str(len(body)))
        self.send_header('Cache-Control','no-store')
        self.send_header('X-Content-Type-Options','nosniff')
        self.send_header('Cross-Origin-Resource-Policy','same-origin')
        self.send_header('Referrer-Policy','no-referrer')
        self.send_header('Content-Security-Policy',"frame-ancestors 'self'; base-uri 'none'; object-src 'none'"+("; connect-src 'self'" if self.path not in ('/','/field') else ""))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        if not self.allowed() or self.path not in self.server.files:
            return self.send_error(404)
        self.reply(*self.server.files[self.path])
    def do_POST(self):
        if (not self.allowed() or self.path!='/echo' or self.headers.get('X-Lab')!='echo'
                or self.headers.get('Origin')!='http://'+self.server.host or 'Transfer-Encoding' in self.headers):
            return self.send_error(403)
        try:
            n=int(self.headers.get('Content-Length','-1'))
        except ValueError:
            n=-1
        if not 0<n<=10*1024*1024:
            return self.send_error(413)
        self.connection.settimeout(8)
        body=self.rfile.read(n)
        if len(body)!=n:
            return self.send_error(400)
        self.reply('application/octet-stream',body)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    subs=parser.add_subparsers(dest='action',required=True)
    s=subs.add_parser('serve',help='L0–L6 on 127.0.0.1')
    s.add_argument('--open',action='store_true')
    subs.add_parser('export',help='L0–L5 in one offline HTML file').add_argument('file',type=Path)
    subs.add_parser('field',help='N2 opt-in relay experiment').add_argument('file',type=Path)
    subs.add_parser('study',help='N2 offline batch and paired study').add_argument('file',type=Path)
    args=parser.parse_args()
    if args.action in ('export','study','field'):
        if args.file.suffix.lower()!='.html' or args.file.resolve().is_relative_to(ROOT):
            parser.error('Выберите новый .html вне network/')
        with args.file.open('xb') as f:
            f.write(field() if args.action=='field' else study() if args.action=='study' else page(False))
        print(args.file)
        return
    with ThreadingHTTPServer(('127.0.0.1',0),Handler) as server:
        server.host='127.0.0.1:'+str(server.server_port)
        server.files=routes()
        url='http://'+server.host+'/'
        print(url,flush=True)
        if args.open:
            webbrowser.open(url)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass

if __name__=='__main__':
    main()
