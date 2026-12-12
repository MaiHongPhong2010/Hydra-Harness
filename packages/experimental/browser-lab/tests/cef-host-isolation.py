"""Verify the CEF worker cannot reach its paired Host through document or worker traffic."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location('cef_worker', Path(__file__).with_name('cef-worker-shutdown.py'))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)

PAGE = '''<!doctype html><title>CEF Host isolation</title><script>
window.receipt = {started:[],completed:[],details:{},finished:false};
const mark = (key, operation) => {receipt.started.push(key); return operation.catch(() => {}).finally(() => receipt.completed.push(key));};
const ws = target => new Promise(resolve => {const socket=new WebSocket(target);socket.onopen=()=>{socket.close();resolve()};socket.onerror=resolve;setTimeout(()=>{socket.close();resolve()},2500)});
async function exercise(port) {
 const targets = ['127.0.0.1','localhost','127.1','2130706433'].map(host=>'http://'+host+':'+port+'/blocked');
 const jobs = targets.map((target,index)=>mark('fetch-'+index,fetch(target,{mode:'no-cors'})));
 jobs.push(mark('redirect',fetch('/redirect?port='+port,{mode:'no-cors'})));
 jobs.push(mark('websocket',ws('ws://127.0.0.1:'+port+'/blocked-socket')));
 jobs.push(mark('allowed-websocket',ws('ws://127.0.0.1:'+location.port+'/allowed-socket')));
 for(const tag of ['img','iframe']) { const element=document.createElement(tag); element.src=targets[0]+'-'+tag; document.body.appendChild(element); receipt.started.push(tag); }
 jobs.push(mark('dedicated-worker',new Promise(resolve=>{const worker=new Worker('/worker.js?port='+port);worker.onmessage=event=>{receipt.details.worker=event.data;worker.terminate();resolve()};worker.onerror=resolve;setTimeout(resolve,4000)})));
 jobs.push(mark('service-worker',(async()=>{const registration=await navigator.serviceWorker.register('/sw.js');await navigator.serviceWorker.ready;const worker=registration.active||registration.waiting||registration.installing;await new Promise(resolve=>{if(worker.state==='activated')return resolve();worker.addEventListener('statechange',()=>{if(worker.state==='activated')resolve()})});const channel=new MessageChannel();await new Promise(resolve=>{channel.port1.onmessage=event=>{receipt.details.serviceWorker=event.data;resolve()};worker.postMessage({port},[channel.port2]);setTimeout(resolve,4000)});await registration.unregister()})()));
 await Promise.all(jobs);await new Promise(resolve=>setTimeout(resolve,250));receipt.finished=true;return receipt;
}
</script><body>Owned isolation fixture</body>'''


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.requests.append(self.path)
        if self.path.startswith('/redirect?port='):
            port = int(self.path.split('=', 1)[1])
            self.send_response(302)
            self.send_header('Location', f'http://127.0.0.1:{port}/blocked-redirect')
            self.end_headers()
            return
        if self.path.startswith('/worker.js?port='):
            port = int(self.path.split('=', 1)[1])
            payload = (f"Promise.allSettled([fetch('/allowed-worker'),fetch('http://127.0.0.1:{port}/blocked-worker',{{mode:'no-cors'}}),"
                       f"new Promise(r=>{{const w=new WebSocket('ws://localhost:{port}/blocked-worker-socket');w.onerror=r;w.onopen=()=>{{w.close();r()}};setTimeout(r,2500)}})])"
                       ".then(()=>postMessage('finished'))").encode()
            mime = 'application/javascript'
        elif self.path == '/sw.js':
            payload = b"self.addEventListener('install',()=>self.skipWaiting());self.addEventListener('activate',e=>e.waitUntil(clients.claim()));self.addEventListener('message',e=>e.waitUntil(fetch('/allowed-service-worker').then(()=>fetch('http://127.0.0.1:'+e.data.port+'/blocked-service-worker',{mode:'no-cors'})).catch(()=>{}).finally(()=>e.ports[0].postMessage('finished'))));"
            mime = 'application/javascript'
        else:
            payload, mime = PAGE.encode(), 'text/html; charset=utf-8'
        self.send_response(200)
        self.send_header('Content-Type', mime)
        self.send_header('Content-Length', str(len(payload)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_args):
        pass


class Host(Page):
    def do_GET(self):
        self.server.requests.append(self.path)
        self.send_response(200)
        self.send_header('Content-Length', '0')
        self.end_headers()


def exercise(worker_path, temporary_root, windows, origin, protected, report):
    profile = Path(tempfile.mkdtemp(prefix='hci-', dir=temporary_root)).resolve(strict=True)
    if profile.parent != temporary_root or profile.is_symlink():
        raise ValueError('The isolation profile escaped its temporary directory')
    worker = fixture.Worker(worker_path, profile, origin, windows, protected.server_port)
    identifier = 0

    def call(method, args=None, agent=False):
        nonlocal identifier
        identifier += 1
        request = {'id': identifier, 'method': method, 'args': args or {}}
        worker.send({'type': 'agent', 'id': identifier, 'message': request} if agent else {'type': 'command', **request})
        result = worker.receive(lambda frame: frame.get('type') == 'reply' and frame.get('id') == identifier, timeout=20)
        if result.get('error'):
            raise RuntimeError(result['error'])
        value = result['value']
        if agent:
            if not value['ok']:
                raise RuntimeError(value)
            return value['result']
        return value

    try:
        ready = worker.receive(lambda frame: frame.get('type') == 'ready')
        if ready.get('protectedHostPort') != protected.server_port:
            raise AssertionError('CEF did not acknowledge the protected Host port')
        call('configure_browser', {'navigationPolicy': 'allow', 'cefAgentSettings': True})
        call('navigate', {'url': origin + '/isolation', 'navigationApproved': True}, agent=True)
        state = call('lab_fixture_evaluate', {'url': origin + '/isolation', 'source': f'exercise({protected.server_port})'})
        expected = {'fetch-0','fetch-1','fetch-2','fetch-3','redirect','websocket','allowed-websocket','img','iframe','dedicated-worker','service-worker'}
        if set(state['started']) != expected or not state['finished']:
            raise AssertionError(f'Not all isolation probes ran: {state}')
        if protected.requests:
            raise AssertionError(f'CEF reached the protected Host: {protected.requests}')
        if state['details'] != {'worker': 'finished', 'serviceWorker': 'finished'}:
            raise AssertionError(f'The worker fetches did not complete: {state}')
        report['receipt'] = state
        report['protectedRequests'] = list(protected.requests)
        report['portAcknowledged'] = True
        worker.send({'type': 'shutdown'})
        worker.process.stdin.close()
        if worker.process.wait(timeout=15) != 0:
            raise AssertionError('CEF failed normal shutdown')
    finally:
        worker.close()
        report['stderr'] = worker.stderr
        report['windowExposures'] = worker.exposed
        report['foregroundChanges'] = worker.foreground_changes
        shutil.rmtree(profile)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--worker', type=Path, required=True)
    parser.add_argument('--temporary-root', type=Path, required=True)
    args = parser.parse_args()
    worker = args.worker.resolve(strict=True)
    temporary_root = args.temporary_root.resolve(strict=True)
    windows = fixture.Windows()
    report = {'status': 'failed', 'worker': str(worker)}
    with ThreadingHTTPServer(('127.0.0.1', 0), Page) as page, ThreadingHTTPServer(('127.0.0.1', 0), Host) as protected:
        page.requests, protected.requests = [], []
        for server in (page, protected):
            threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            fixture.verify_desktop(windows, temporary_root)
            exercise(worker, temporary_root, windows, f'http://127.0.0.1:{page.server_port}', protected, report)
            if not {'/allowed-socket','/allowed-worker','/allowed-service-worker'} <= set(page.requests):
                raise AssertionError(f'The allowed network control probes did not run: {page.requests}')
            if not any(path.startswith('/worker.js') for path in page.requests) or '/sw.js' not in page.requests:
                raise AssertionError('The worker resource probes did not load')
            report['status'] = 'passed'
        finally:
            page.shutdown()
            protected.shutdown()
            windows.close()
            print(json.dumps(report))


if __name__ == '__main__':
    main()
