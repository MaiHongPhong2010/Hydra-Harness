"""Check CEF site permission state and requests without notification delivery or location acquisition."""

import argparse
import hashlib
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
worker_fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(worker_fixture)

PAGE = b'''<!doctype html><title>Private CEF permission policy fixture</title>
<button onclick="void requestLocation()">Request fixture location</button>
<button onclick="void requestNotifications()">Request fixture notifications</button>
<script>
const NativeNotification = window.Notification;
const counters = {toastAttempts:0, unsafeLocationAttempts:0, locationRequests:0, locationSuccesses:0, notificationRequests:0};
const results = {locationCompletions:0,notificationCompletions:0}; const changes = [];
window.Notification = new Proxy(NativeNotification, {
  construct() { counters.toastAttempts++; throw Error('Notification display is forbidden in this fixture'); },
  get(target, key) { return key === 'requestPermission' ? target.requestPermission.bind(target) : Reflect.get(target,key,target); }
});
window.permissionState = async () => {
  const status = await Promise.all(['geolocation','notifications'].map(name => navigator.permissions.query({name})));
  return {geolocation:status[0].state, notifications:status[1].state, notificationApi:NativeNotification.permission,
    counters:{...counters}, results:{...results}, changes:[...changes], secure:isSecureContext};
};
Promise.all(['geolocation','notifications'].map(async name => {
  const status = await navigator.permissions.query({name});
  status.onchange = () => changes.push({name,state:status.state});
}));
window.requestLocation = async () => {
  const status = await navigator.permissions.query({name:'geolocation'});
  if (!['prompt','denied'].includes(status.state)) {
    counters.unsafeLocationAttempts++; throw Error('Location acquisition is forbidden while permission is granted');
  }
  counters.locationRequests++;
  navigator.geolocation.getCurrentPosition(() => {counters.locationSuccesses++; results.location='unexpected-success'; results.locationCompletions++;},
    error => {results.location=error.code; results.locationCompletions++;}, {timeout:3000,maximumAge:0});
};
window.requestNotifications = async () => {
  counters.notificationRequests++;
  results.notifications = await Notification.requestPermission();
  results.notificationCompletions++;
};
</script>'''


class Page(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        frame = self.path == '/capture-frame'
        page = b'<!doctype html><script>parent.postMessage("fixture frame ready", "*")</script>' if frame else PAGE
        self.send_header('Content-Length', str(len(page)))
        self.send_header('Content-Security-Policy',
                         f"default-src 'none'; script-src 'unsafe-inline'; frame-src http://localhost:{self.server.server_port}; worker-src 'none'")
        self.end_headers()
        self.wfile.write(page)

    def log_message(self, *_args):
        pass


class Protocol:
    def __init__(self, worker, origin, report):
        self.worker = worker
        self.origin = origin
        self.report = report
        self.next_id = 0

    def start(self, method, args=None, agent=False):
        self.next_id += 1
        request = {'id': self.next_id, 'method': method, 'args': args or {}}
        self.worker.send({'type': 'agent', 'id': self.next_id, 'message': request} if agent
                         else {'type': 'command', **request})
        return self.next_id, agent

    def finish(self, request):
        identifier, agent = request
        reply = self.worker.receive(lambda frame: frame.get('type') == 'reply' and frame.get('id') == identifier)
        if reply.get('error') is not None:
            raise RuntimeError(f'CEF command failed: {reply}')
        value = reply['value']
        if agent:
            if not value.get('ok'):
                raise RuntimeError(f'CEF agent command failed: {value}')
            return value['result']
        return value

    def call(self, method, args=None, agent=False):
        return self.finish(self.start(method, args, agent))

    def state(self):
        state = self.call('lab_fixture_evaluate', {'url': self.origin + '/permissions', 'source': 'permissionState()'})
        if not state['secure'] or any(state['counters'][key] for key in ('toastAttempts', 'unsafeLocationAttempts', 'locationSuccesses')):
            raise RuntimeError(f'Unsafe permission fixture state: {state}')
        return state

    def expect(self, operation, geolocation, notifications, result=None):
        deadline = time.monotonic() + 5
        while True:
            state = self.state()
            api = {'prompt': 'default', 'granted': 'granted', 'denied': 'denied'}[notifications]
            matched = state['geolocation'] == geolocation and state['notifications'] == notifications and state['notificationApi'] == api
            if matched and (result is None or all(state['results'].get(key) == value for key, value in result.items())):
                self.report['operations'].append({'operation': operation, 'state': state})
                return state
            if time.monotonic() >= deadline:
                raise RuntimeError(f'{operation}: unexpected permission state: {state}')
            time.sleep(.05)

    def configure(self, geolocation=None, notifications=None):
        rules = {key: {} for key in ('access', 'media', 'geolocation', 'notifications')}
        for key, value in (('geolocation', geolocation), ('notifications', notifications)):
            if value is not None:
                rules[key][self.origin] = value
        self.call('lab_configure_sites', rules)

    def check_capture_policy(self):
        url = self.origin + '/permissions'
        embedded = self.origin.replace('127.0.0.1', 'localhost', 1)
        script = f"""(() => {{
            const child = document.createElement('iframe');
            const loaded = event => {{
                if (event.source !== child.contentWindow || event.origin !== {json.dumps(embedded)} || event.data !== 'fixture frame ready') return;
                window.screenshotFixtureFrameReady = true;
                window.removeEventListener('message', loaded);
            }};
            window.addEventListener('message', loaded);
            child.src = {json.dumps(embedded + '/capture-frame')};
            document.body.append(child);
            return true;
        }})()"""
        self.call('lab_fixture_evaluate', {'url': url, 'source': script})
        deadline = time.monotonic() + 5
        while self.call('lab_fixture_evaluate', {'url': url, 'source': 'window.screenshotFixtureFrameReady === true'}) is not True:
            if time.monotonic() >= deadline:
                raise RuntimeError('The cross-origin screenshot fixture did not load')
            time.sleep(.05)
        self.call('lab_configure_sites', {'access': {embedded: 'block'}, 'media': {}, 'geolocation': {}, 'notifications': {}})

        tab_id = self.call('lab_tabs')['agentTabId']

        def settled_document(previous=None):
            deadline = time.monotonic() + 5
            while True:
                page = self.call('lab_observe', {'tabId': tab_id, 'metadataOnly': True}, agent=True)
                if page['settled'] and page['document'] != previous:
                    return page['document']
                if time.monotonic() >= deadline:
                    raise RuntimeError(f'The screenshot fixture document did not settle: {page}')
                time.sleep(.05)

        def capture(document):
            return self.call('lab_screenshot', {'tabId': tab_id, 'document': document,
                             'clip': {'x': 0, 'y': 0, 'width': 256, 'height': 80}}, agent=True)

        blocked_document = settled_document()
        try:
            capture(blocked_document)
        except RuntimeError as error:
            if 'A loaded Browser frame is blocked by browsing permissions' not in str(error):
                raise
        else:
            raise RuntimeError('A Browser screenshot included a tab with a blocked frame')
        self.call('navigate', {'url': url, 'navigationApproved': True}, agent=True)
        control_document = settled_document(blocked_document)
        self.expect('capture-control-doc-ready', 'prompt', 'prompt')
        image = capture(control_document)
        if image.get('mediaType') != 'image/png' or not image.get('data', '').startswith('iVBOR'):
            raise RuntimeError('Browser screenshot failed on a tab with no blocked frame')
        self.report['capturePolicy'] = {'loadedFrameBlocked': True, 'allowedCaptureBytes': image['bytes']}
        self.configure()

    def prompt(self, kind):
        state = self.state()
        if state[kind] != 'prompt':
            raise RuntimeError(f'{kind} is not ready to ask: {state}')
        label = 'Request fixture location' if kind == 'geolocation' else 'Request fixture notifications'
        clicked = self.start('click_element', {'name': label}, agent=True)
        try:
            prompt = self.worker.receive(lambda frame: frame.get('type') == 'agent'
                                         and frame.get('message', {}).get('event') == 'browser:permission')['message']
        except RuntimeError:
            self.report['requestFailure'] = {'kind': kind, 'state': self.state()}
            self.report['requestFailure']['console'] = self.call('console_messages', {'level': 'debug'}, agent=True)
            raise
        if prompt['tabId'] != 1 or prompt['request'] != {'kind': kind, 'origin': self.origin, 'scope': 'site'}:
            raise RuntimeError(f'Unexpected site permission prompt: {prompt}')
        return prompt, clicked

    def decide(self, kind, choice):
        prompt, clicked = self.prompt(kind)
        self.call('browser_permission_response', {'id': prompt['id'], 'choice': choice}, agent=True)
        if choice in ('always', 'block'):
            decision = self.worker.receive(lambda frame: frame.get('event') == 'hydra-desktop:cef-site-permission-decision')['value']
            expected = {'id': prompt['id'], 'tabId': 1, 'origin': self.origin, 'kind': kind, 'allow': choice == 'always'}
            if decision != expected:
                raise RuntimeError(f'Unexpected persistence request: {decision}')
            # Only the worker acknowledgement is under test; this does not assert Host persistence.
            self.call('lab_site_permission_committed', {'id': prompt['id'], 'accepted': choice == 'always'})
        self.finish(clicked)
        self.report['decisions'].append({'kind': kind, 'choice': choice, 'id': prompt['id']})


def exercise(executable, temporary_root, windows, origin, report):
    profile = Path(tempfile.mkdtemp(prefix='hcf-', dir=temporary_root)).resolve(strict=True)
    if profile.parent != temporary_root or profile.is_symlink():
        raise RuntimeError('Disposable profile escaped its temporary directory')
    worker = None
    try:
        worker = worker_fixture.Worker(executable, profile, origin, windows)
        ready = worker.receive(lambda frame: frame.get('type') == 'ready')
        root = int(ready['handle'], 16)
        owned = [window for window in windows.inventory(worker.process.pid) if window['handle'] == root and window['class'] == 'HydraCefLab']
        if len(owned) != 1:
            raise RuntimeError('CEF root does not belong to the private desktop')
        report.update(pid=worker.process.pid, root=owned[0], rootDesktopVerified=True)
        protocol = Protocol(worker, origin, report)
        protocol.call('configure_browser', {'navigationPolicy': 'allow', 'cefAgentSettings': True})
        protocol.call('navigate', {'url': origin + '/permissions', 'navigationApproved': True}, agent=True)
        protocol.expect('initial-defaults', 'prompt', 'prompt')
        protocol.check_capture_policy()
        protocol.configure('allow', 'allow')
        allowed = protocol.expect('configured-allow-query-only', 'granted', 'granted')
        if allowed['counters']['locationRequests']:
            raise RuntimeError('Location was requested while checking configured allow')
        protocol.configure('block', 'block')
        protocol.expect('configured-block', 'denied', 'denied')
        protocol.configure()
        protocol.expect('reset-defaults', 'prompt', 'prompt')
        protocol.decide('notifications', 'always')
        protocol.expect('notification-allow-acknowledged', 'prompt', 'granted', {'notifications': 'granted', 'notificationCompletions': 1})
        protocol.configure()
        protocol.expect('notification-reset', 'prompt', 'prompt')
        protocol.decide('notifications', 'block')
        protocol.expect('notification-block-acknowledged', 'prompt', 'denied', {'notifications': 'denied', 'notificationCompletions': 2})
        protocol.configure()
        protocol.expect('notification-block-reset', 'prompt', 'prompt')
        prompts = sum(event['frame'].get('message', {}).get('event') == 'browser:permission' for event in worker.frames)
        protocol.call('click_element', {'name': 'Request fixture notifications'}, agent=True)
        protocol.expect('notification-denial-cooldown', 'prompt', 'prompt', {'notifications': 'default', 'notificationCompletions': 3})
        if sum(event['frame'].get('message', {}).get('event') == 'browser:permission' for event in worker.frames) != prompts:
            raise RuntimeError('Chromium repeated a notification question during its denial cooldown')
        protocol.call('navigate', {'url': origin + '/permissions', 'navigationApproved': True}, agent=True)
        protocol.expect('new-document-after-notification-denial', 'prompt', 'prompt')
        protocol.decide('notifications', 'dismiss')
        protocol.expect('notification-dismiss', 'prompt', 'prompt', {'notifications': 'default', 'notificationCompletions': 1})
        protocol.decide('geolocation', 'block')
        protocol.expect('location-denied-without-acquisition', 'denied', 'prompt', {'location': 1, 'locationCompletions': 1})
        protocol.configure()
        protocol.expect('location-reset', 'prompt', 'prompt')
        protocol.decide('geolocation', 'dismiss')
        protocol.expect('location-dismiss', 'prompt', 'prompt', {'location': 1, 'locationCompletions': 2})
        prompt, clicked = protocol.prompt('notifications')
        worker.send({'type': 'cancel', 'id': 10000})
        cancellation = worker.receive(lambda frame: frame.get('type') == 'agent'
                                      and frame.get('message', {}).get('event') == 'browser:permission-cancelled')['message']
        if cancellation['id'] != prompt['id']:
            raise RuntimeError('Takeover cancelled a different permission prompt')
        cancelled = worker.receive(lambda frame: frame.get('type') == 'reply' and frame.get('id') == 10000)
        if cancelled.get('error') is not None:
            raise RuntimeError(f'Takeover acknowledgement failed: {cancelled}')
        protocol.call('browser_permission_response', {'id': prompt['id'], 'choice': 'always'}, agent=True)
        protocol.call('lab_site_permission_committed', {'id': prompt['id'], 'accepted': True})
        tabs = protocol.call('lab_tabs')
        if tabs['agentTabId'] is not None:
            raise RuntimeError('Late permission reply reclaimed the user tab')
        report['takeover'] = {'cancelledId': cancellation['id'], 'agentTabId': tabs['agentTabId']}
        protocol.expect('takeover-rejects-late-grant', 'prompt', 'prompt', {'notifications': 'default', 'notificationCompletions': 2})
        protocol.call('lab_claim_tab', agent=True)
        pending, _clicked = protocol.prompt('notifications')
        report['shutdownPendingNotification'] = pending['id']
        report['preShutdownState'] = protocol.state()
        report['nativeFocus'] = worker_fixture.native_focus(windows, windows.api.GetWindowThreadProcessId(root, None), temporary_root)
        if windows.api.IsWindowVisible(root) or any(sample['active'] or sample['focus'] for sample in report['nativeFocus']):
            raise RuntimeError('Site permission fixture acquired native focus or exposed its root')
        started = time.monotonic()
        worker.send({'type': 'shutdown'})
        worker.process.stdin.close()
        report['exitCode'] = worker.process.wait(10)
        report['shutdownToExitSeconds'] = round(time.monotonic() - started, 4)
    finally:
        try:
            if worker is not None:
                worker.close()
                report.update(frames=worker.frames, stderr=''.join(worker.stderr), stdoutEofSeconds=worker.stdout_closed,
                              windowViolations=worker.exposed, foregroundChanges=list(worker.foreground_changes.values()),
                              foregroundUnchanged=windows.foreground() == worker.foreground)
        finally:
            if profile.parent != temporary_root or profile.is_symlink():
                raise RuntimeError('Refusing cleanup outside the disposable profile')
            for attempt in range(21):
                try:
                    shutil.rmtree(profile)
                    break
                except OSError:
                    if attempt == 20:
                        raise
                    time.sleep(.1)
            report['profileRemoved'] = not profile.exists()
    if report['exitCode'] != 0 or report['windowViolations'] or not report['stdoutEofSeconds']:
        raise RuntimeError('Site permission worker did not shut down cleanly')
    if not any(event['frame'].get('type') == 'cef-shutdown' for event in report['frames']):
        raise RuntimeError('CEF exited without its shutdown marker')
    if not any(event['frame'].get('message', {}).get('event') == 'browser:permission-cancelled'
               and event['frame']['message']['id'] == report['shutdownPendingNotification'] for event in report['frames']):
        raise RuntimeError('Shutdown did not withdraw the pending notification question')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--worker', type=Path, required=True)
    parser.add_argument('--temporary-root', type=Path, required=True)
    args = parser.parse_args()
    if os.name != 'nt':
        parser.error('This fixture requires Windows x64')
    executable = args.worker.resolve(strict=True)
    temporary_root = args.temporary_root.resolve(strict=True)
    if executable.name != 'hydra_cef_worker.exe' or not executable.is_file() or not temporary_root.is_dir():
        parser.error('Select a CEF worker and an existing short temporary directory')
    artifacts = {}
    for name in (executable.name, 'hydra_cef_worker.dll', 'libcef.dll'):
        with executable.with_name(name).open('rb') as stream:
            artifacts[name] = hashlib.file_digest(stream, 'sha256').hexdigest()
    report = {'worker': str(executable), 'sha256': artifacts, 'operations': [], 'decisions': [],
              'desktop': 'isolated-without-switching', 'status': 'failed',
              'limitations': ['No notification delivery or location acquisition', 'No Host settings-file persistence or Desktop lifecycle assertion']}
    with ThreadingHTTPServer(('127.0.0.1', 0), Page) as server:
        windows = worker_fixture.Windows()
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            worker_fixture.verify_desktop(windows, temporary_root)
            report['childDesktopVerified'] = True
            exercise(executable, temporary_root, windows, f'http://127.0.0.1:{server.server_port}', report)
            report['status'] = 'passed'
        except Exception as error:
            report['error'] = str(error)
        finally:
            server.shutdown()
            thread.join(3)
            windows.close()
    print(json.dumps(report))
    return 0 if report['status'] == 'passed' else 1


if __name__ == '__main__':
    sys.exit(main())
