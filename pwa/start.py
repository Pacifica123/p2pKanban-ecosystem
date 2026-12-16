"""Loopback-only preview. Static bytes are loaded into memory before serving."""
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
import argparse, os, shutil, subprocess, tempfile
from pathlib import Path
from verify import check,site
types={'.html':'text/html; charset=utf-8','.webmanifest':'application/manifest+json','.json':'application/json','.css':'text/css','.js':'text/javascript','.png':'image/png','.txt':'text/plain; charset=utf-8'}
class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get('Host') not in ('127.0.0.1:8796','localhost:8796'):
            self.send_error(403);return
        path=self.path.split('?')[0]
        if path=='/':path='/index.html'
        if path not in self.server.assets:
            self.send_error(404);return
        b=self.server.assets[path]
        self.send_response(200)
        self.send_header('Content-Type',types[Path(path).suffix])
        self.send_header('Content-Length',str(len(b)))
        self.send_header('Cache-Control','no-cache')
        self.send_header('X-Content-Type-Options','nosniff')
        self.send_header('X-Frame-Options','DENY')
        self.send_header('Referrer-Policy','no-referrer')
        self.send_header('Content-Security-Policy',"default-src 'self'; connect-src 'self' wss:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; media-src 'self' blob:")
        self.end_headers();self.wfile.write(b)
    def log_message(self,*a):pass
def main():
    parser=argparse.ArgumentParser()
    parser.add_argument('--usb',action='store_true',help='Open on one Android device via adb reverse')
    args=parser.parse_args()
    check()
    assets={'/'+p.name:p.read_bytes() for p in site.iterdir()}
    os.chdir(tempfile.gettempdir())
    url='http://localhost:8796/'
    with ThreadingHTTPServer(('127.0.0.1',8796),Page) as server:
        server.assets=assets
        if args.usb:
            if not shutil.which('adb'):raise SystemExit('Нужен adb. В Manjaro установите android-tools и включите отладку USB на телефоне.')
            subprocess.run(['adb','reverse','--no-rebind','tcp:8796','tcp:8796'],check=True)
        try:
            if args.usb:subprocess.run(['adb','shell','am','start','-a','android.intent.action.VIEW','-d',url],check=False)
            print('Откройте',url,'в Chrome. Дождитесь «Офлайн готов». Остановка Ctrl+C.',flush=True)
            server.serve_forever()
        except KeyboardInterrupt:pass
        finally:
            if args.usb:subprocess.run(['adb','reverse','--remove','tcp:8796'],check=False,timeout=8)
if __name__=='__main__':main()
