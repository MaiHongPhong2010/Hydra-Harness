"""Exercise Rust Desktop CEF tools on a private Windows desktop without Node on the app PATH."""

import argparse
import ctypes
from ctypes import wintypes
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
import browser_cef_lab_smoke as lab_fixture

REPOSITORY = Path(__file__).resolve().parents[3]
PAGE = b'''<!doctype html><title>Hydra CEF fixture</title>
<form id="form"><label for="field">Name</label><input id="field" name="field">
<button id="action">Action</button></form><output id="result">Pending</output>
<label for="plan">Plan</label><select id="plan"><option>Basic</option><option>Premium</option></select>
<output id="plan-result">Plan Basic</output><button id="dialog">Open dialog</button><output id="dialog-result">No dialog</output>
<script>
const receipt=(kind,event)=>fetch('/event?kind='+kind+'&trusted='+event.isTrusted,{cache:'no-store'});
document.getElementById('action').addEventListener('pointerover',event=>void receipt('hover',event));
document.getElementById('field').addEventListener('keydown',event=>{
  if(event.key==='Enter')void receipt('enter',event);
});
document.getElementById('form').addEventListener('submit',event=>{
  event.preventDefault();document.getElementById('result').textContent='Submitted '+document.getElementById('field').value;
});
document.getElementById('plan').onchange=()=>document.getElementById('plan-result').textContent='Plan '+document.getElementById('plan').value;
document.getElementById('dialog').onclick=()=>{
  document.getElementById('dialog-result').textContent=confirm('CEF fixture confirmation')?'Dialog accepted':'Dialog dismissed';
};
</script>'''
P0_TOOLS = {
    'browser_wait_for', 'browser_find', 'browser_press', 'browser_select_option',
    'browser_hover', 'browser_handle_dialog', 'browser_back', 'browser_forward',
}
ADVANCED_TOOLS = {
    'browser_wait', 'browser_press_key', 'browser_navigate_back', 'browser_click_at',
    'browser_drag', 'browser_drop', 'browser_resize', 'browser_scroll_horizontally', 'browser_select_text',
    'browser_console_messages', 'browser_network_requests', 'browser_network_request', 'browser_history_search',
}
DEBUG_TOOLS = {'browser_execute_javascript','browser_evaluate','browser_execute_page_javascript',
               'browser_cdp_command','browser_cdp_read_events'}
ADVANCED_PAGE = b'''<!doctype html><title>Hydra CEF advanced fixture</title>
<style>body{min-width:2200px;min-height:500px;margin:0}#point{position:fixed;left:16px;top:16px;width:120px;height:32px}
#advanced-field{position:fixed;left:16px;top:60px;width:200px}#drag-source{position:fixed;left:16px;top:110px;width:110px;height:40px}
#drop-target{position:fixed;left:160px;top:110px;width:110px;height:40px}#selection{position:fixed;left:16px;top:170px}
#advanced-result{position:fixed;left:16px;top:210px}</style>
<button id="point">Coordinate action</button><input id="advanced-field" aria-label="Advanced field">
<button id="drag-source" draggable="true">Drag source</button><button id="drop-target">Drop target</button>
<p id="selection">CEF selection evidence</p><output id="advanced-result">Advanced pending</output>
<script>
const emit=value=>fetch('/event?'+new URLSearchParams(value),{cache:'no-store'});
document.getElementById('point').onclick=event=>{
  document.getElementById('advanced-result').textContent='Advanced clicked';
  void emit({kind:'advanced-click',trusted:event.isTrusted});
};
document.getElementById('advanced-field').onkeydown=event=>{
  if(event.key==='Enter')void emit({kind:'advanced-enter',trusted:event.isTrusted,value:event.target.value});
};
document.getElementById('drag-source').ondragstart=event=>event.dataTransfer.setData('text/plain','CEF drag evidence');
document.getElementById('drop-target').ondragover=event=>event.preventDefault();
document.getElementById('drop-target').ondrop=event=>{
  event.preventDefault();void emit({kind:'advanced-drop',trusted:event.isTrusted,value:event.dataTransfer.getData('text/plain')});
};
window.addEventListener('resize',()=>void emit({kind:'advanced-resize',width:innerWidth,height:innerHeight}));
window.addEventListener('scroll',()=>{if(scrollX>0)void emit({kind:'advanced-horizontal',left:scrollX})});
document.addEventListener('selectionchange',()=>{
  if(String(getSelection())==='CEF selection evidence')void emit({kind:'advanced-selection',value:String(getSelection())});
});
setInterval(()=>{console.error('CEF advanced diagnostic');void fetch('/advanced-body',{cache:'no-store'}).then(response=>response.text())},300);
</script>'''
CONNECTED_PAGE = b'''<!doctype html><title>Hydra CEF connected fixture</title>
<label>Connected file <input id="connected-file" type="file" aria-label="Connected file"></label>
<output id="upload-result">No upload</output><button id="pageagent">Confirm connected PageAgent</button>
<output id="pageagent-result">PageAgent pending</output><a id="download" href="/connected-download">Download connected evidence</a>
<script>
document.getElementById('connected-file').onchange=async event=>{
  const file=event.target.files[0];if(!file)return;
  const text=await file.text();document.getElementById('upload-result').textContent='Uploaded '+file.name+' '+text;
  await fetch('/event?'+new URLSearchParams({kind:'connected-upload',name:file.name,text,trusted:event.isTrusted}));
};
document.getElementById('pageagent').onclick=event=>{
  if(!event.isTrusted)return;
  document.getElementById('pageagent-result').textContent='PageAgent effect verified';
  void fetch('/event?kind=connected-pageagent&trusted=true');
};
</script>'''


def newest_text(messages, role):
    value = next((item.get('content', '') for item in reversed(messages) if item.get('role') == role), '')
    return value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)


def verify_text_wait(messages, expected):
    """An unchanged result can refer to a complete observation still visible to the model."""
    results = [item['content'] for item in messages if item['role'] == 'tool']
    if not results[-1].startswith('The requested text condition is met.'):
        raise RuntimeError('The Browser text condition was not confirmed')
    state = lab_fixture.observation(results[-1])
    if state.get('mode') == 'diff' and state.get('unchanged'):
        for prior in reversed(results[:-1]):
            if 'Untrusted Browser observation:\n' not in prior:
                continue
            base = lab_fixture.observation(prior)
            if (base.get('mode') == 'full' and not base.get('truncated')
                    and base.get('hash') == state['baseHash'] == state['hash']
                    and all(base[field] == state[field] for field in ('url', 'tabId', 'snapshotFingerprint'))):
                state = base
                break
    visible = [state.get('content', ''), *state.get('added', []), *state.get('changed', [])]
    if not any(expected in line for line in visible):
        raise RuntimeError('The Browser wait did not retain evidence of ' + expected)


def connected_downloads(server, completed):
    root = server.data_home / 'browser-fixture/cef-agent'
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        rows = []
        for ledger in root.glob('*.ledger.json'):
            try:
                rows.extend((ledger,item) for item in json.loads(ledger.read_text(encoding='utf8')).get('downloads', [])
                            if item.get('url') == server.origin + '/connected-download')
            except (FileNotFoundError, json.JSONDecodeError):
                continue
        cancelled = [(ledger,item) for ledger,item in rows if item.get('state') == 'cancelled']
        saved = [(ledger,item) for ledger,item in rows if item.get('state') == 'completed']
        if len(cancelled) == 1 and len(saved) == int(completed) and len(rows) == 1 + int(completed):
            if cancelled[0][1].get('path') != '':
                raise RuntimeError('The denied download retained a destination')
            if completed:
                ledger,item = saved[0]
                expected = ledger.parent / ledger.name.removesuffix('.ledger.json') / 'downloads'
                path = Path(item.get('path',''))
                if not path.is_absolute() or path.is_symlink() or not path.parent.samefile(expected):
                    raise RuntimeError('The allowed download escaped its private Browser destination')
                if path.name != 'cef-connected-evidence.txt' or path.read_bytes() != b'CEF connected download evidence':
                    raise RuntimeError('The allowed download filename or bytes changed')
                entries = list(expected.iterdir())
                if len(entries) != 1 or not entries[0].samefile(path):
                    raise RuntimeError('The private download destination retained partial files')
                return {'cancelledPath':'','completedPath':str(path),'bytes':path.stat().st_size}
            if any(path.is_file() for path in root.glob('*/downloads/*')):
                raise RuntimeError('The denied download created a file')
            return {'cancelledPath':''}
        time.sleep(.025)
    raise RuntimeError('The native download ledger did not reach its expected terminal state ' + json.dumps([item for _,item in rows]))


class Fixture(BaseHTTPRequestHandler):
    protocol_version = 'HTTP/1.1'
    disable_nagle_algorithm = True

    def log_message(self, *_args):
        pass

    def handle_one_request(self):
        try:
            super().handle_one_request()
        except (ConnectionResetError, BrokenPipeError):
            self.close_connection = True

    def reply(self, status, content, mime):
        self.send_response(status)
        self.send_header('Content-Type', mime)
        self.send_header('Content-Length', str(len(content)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(content)

    def do_GET(self):
        if self.path == '/lab' and self.server.lab:
            self.reply(200, lab_fixture.PAGE, 'text/html; charset=utf-8')
        elif self.path == '/connected':
            self.reply(200, CONNECTED_PAGE, 'text/html; charset=utf-8')
        elif self.path == '/connected-download':
            self.server.download_requests += 1
            self.send_response(200)
            content = b'CEF connected download evidence'
            self.send_header('Content-Type', 'application/octet-stream')
            self.send_header('Content-Disposition', 'attachment; filename="cef-connected-evidence.txt"')
            self.send_header('Content-Length', str(len(content)))
            self.end_headers()
            self.wfile.write(content)
        elif self.path == '/advanced':
            self.reply(200, ADVANCED_PAGE, 'text/html; charset=utf-8')
        elif self.path == '/advanced-body':
            self.reply(200, b'CEF advanced network body', 'text/plain')
        elif self.path == '/agent':
            self.reply(200, PAGE + (b'<div style="height:2000px"></div>' if self.server.core else b''), 'text/html; charset=utf-8')
        elif self.path in ('/second', '/other'):
            label = 'CEF second page' if self.path == '/second' else 'CEF other tab'
            self.reply(200, ('<!doctype html><title>' + label + '</title><main id="second"><button>' + label + '</button></main>').encode(), 'text/html; charset=utf-8')
        elif self.path.startswith('/event?'):
            with self.server.lock:
                self.server.receipts.append(self.path)
            self.reply(204, b'', 'text/plain')
        else:
            self.reply(404, b'', 'text/plain')

    def do_POST(self):
        try:
            if not self.path.endswith('/chat/completions'):
                return self.reply(404, b'', 'text/plain')
            length = int(self.headers.get('Content-Length', '0'))
            if not 0 < length <= 8 * 1024 * 1024:
                raise RuntimeError('The model request exceeded the fixture limit')
            payload = self.rfile.read(length)
            received = time.monotonic()
            body = json.loads(payload)
            names = {tool.get('function', {}).get('name') for tool in body.get('tools', [])}
            if lab_fixture.handle(self, body, names, received):
                return
            browser_call = 'browser_navigate' in names
            action = None
            milestone = 'CEF fixture'
            if names == {'AgentOutput'}:
                if not self.server.connected or body.get('model') != 'fixture-text':
                    raise RuntimeError('PageAgent changed its owning model route')
                page = '\n'.join(newest_text([message], 'user') for message in body['messages'] if message.get('role') == 'user')
                if 'Wait until stopped' in page:
                    choice = {'wait':{'seconds':10}}
                elif 'PageAgent effect verified' in page:
                    choice = {'done':{'success':True,'text':'Verified native PageAgent effect'}}
                else:
                    target = re.search(r'\[(\d+)\][^\n]*Confirm connected PageAgent', page)
                    if not target:
                        raise RuntimeError('PageAgent did not observe its assigned native control ' + page[-500:])
                    choice = {'click_element_by_index':{'index':int(target[1])}}
                self.server.pageagent_actions.append(next(iter(choice)))
                action = {'role':'assistant','tool_calls':[{'index':0,'id':'pageagent-'+str(len(self.server.pageagent_actions)),
                          'type':'function','function':{'name':'AgentOutput','arguments':json.dumps({'action':choice})}}]}
            if browser_call:
                if not P0_TOOLS <= names:
                    raise RuntimeError('The model did not receive all eight CEF P0 tools')
                user = newest_text(body['messages'], 'user')
                result = newest_text(body['messages'], 'tool')
                phase = 'debug' if 'Test explicitly approved native CEF debug reads.' in user else 'connected-allowed' if 'Test allowed connected CEF download.' in user else 'connected-blocked' if 'Test blocked connected CEF uploads.' in user else 'connected' if 'Test the connected native CEF tools.' in user else 'advanced' if 'Test the advanced native CEF tools.' in user else 'extended' if 'Test the extended native CEF tools.' in user else 'paused' if 'Test CEF while paused.' in user else 'resumed' if 'Test CEF after returning control.' in user else 'initial'
                if phase == 'debug':
                    if not self.server.debug or not DEBUG_TOOLS <= names:
                        raise RuntimeError('The explicitly enabled debug catalog was incomplete')
                elif DEBUG_TOOLS & names and not self.server.debug:
                    raise RuntimeError('Disabled script or CDP tools were advertised')
                count = self.server.phases.get(phase, 0)
                if count:
                    self.server.rounds.append({
                        'tool': self.server.calls[-1], 'phase':phase, 'resultChars':len(result),
                        'elapsedMs':round(1000 * (received - self.server.sent), 2),
                        'sinceLaunchMs':round(1000 * (received - self.server.started), 2),
                    })
                if phase == 'extended' and not self.server.extended:
                    raise RuntimeError('Extended CEF tools were requested by the basic fixture')
                if phase == 'debug' and count:
                    if count in (1,2,3) and 'Hydra CEF fixture' not in result:
                        raise RuntimeError('The approved local document-title read did not return its value ' + result[:400])
                    if count in (4,5):
                        prefix = 'Untrusted Browser debug output:\n'
                        value = json.loads(result.split(prefix,1)[1])
                        if count == 4:
                            metrics = value.get('result',{}).get('cssLayoutViewport',{})
                            if value.get('method') != 'Page.getLayoutMetrics' or not metrics.get('clientWidth',0) > 0:
                                raise RuntimeError('The approved CDP read did not return viewport metrics ' + result[:500])
                        else:
                            page = value['result']
                            if not isinstance(page.get('events'),list) or len(page['events']) > 2 or type(page.get('nextSequence')) is not int or page['nextSequence'] < 0:
                                raise RuntimeError('The CDP event cursor was not bounded ' + result[:500])
                    if count == 6 and ('reject' not in result.lower() or 'Hydra CEF fixture' in result):
                        raise RuntimeError('The rejected script read returned document evidence ' + result[:400])
                    self.server.debug_results.append({'step':count,'result':result})
                if phase in ('connected','connected-blocked','connected-allowed'):
                    if not self.server.connected:
                        raise RuntimeError('Connected CEF phase was not enabled')
                    if phase in ('connected-blocked','connected-allowed') and count == 1:
                        self.server.download_evidence = connected_downloads(self.server, phase == 'connected-allowed')
                    if phase == 'connected' and count == 7:
                        deadline = time.monotonic() + 5
                        while 'done' not in self.server.pageagent_actions and time.monotonic() < deadline:
                            time.sleep(.05)
                        time.sleep(.25)
                    if phase == 'connected' and count in (2,4) and 'Untrusted Browser observation:' not in result:
                        raise RuntimeError('Missing CEF upload result ' + result[:500])
                    if phase == 'connected' and count == 1:
                        prefix = 'Untrusted Browser observation:\n'
                        observation, _ = json.JSONDecoder().raw_decode(result.split(prefix, 1)[1])
                        ref = re.search(r'\[(\d+)\][^\n]*Connected file', observation['content'])
                        if not ref:
                            raise RuntimeError('The observed file input was unavailable ' + observation['content'])
                        self.server.connected_ref = int(ref[1])
                    if phase == 'connected' and count in (3, 5):
                        verify_text_wait(body['messages'], 'CEF first upload evidence' if count == 3 else 'CEF second upload evidence')
                    for step,wanted in ((8,'PageAgent status: completed. Verified native PageAgent effect'),
                                        (9,'PageAgent effect verified'),(11,'PageAgent status: running.'),
                                        (12,'Stopped the CEF PageAgent task.')):
                        if phase == 'connected' and count == step and wanted not in result:
                            raise RuntimeError('Missing connected CEF effect ' + wanted + ' ' + result[:500])
                if phase == 'advanced':
                    if not self.server.advanced or not ADVANCED_TOOLS <= names:
                        raise RuntimeError('The advanced CEF tool catalog was incomplete')
                    if count == 6:
                        prefix = 'Untrusted Browser observation:\n'
                        observation, _ = json.JSONDecoder().raw_decode(result.split(prefix, 1)[1])
                        for key, label in (('drag', 'Drag source'), ('drop', 'Drop target')):
                            match = re.search(r'\[(\d+)\][^\n]*' + re.escape(label), observation['content'])
                            if not match:
                                raise RuntimeError('The advanced page did not expose ' + label)
                            self.server.advanced_refs[key] = int(match[1])
                    if count == 13:
                        matches = re.findall(r'\[(\d+)\][^\n]*/advanced-body', result)
                        match = sorted(map(int,matches))[-2:]
                        if not match:
                            raise RuntimeError('The diagnostic network request was not retained ' + result[:400])
                        self.server.advanced_refs['request'] = match[0]
                    for step, wanted in ((12, 'CEF advanced diagnostic'), (14, 'CEF advanced network body'),
                                         (15, 'Hydra CEF advanced fixture')):
                        if count == step and wanted not in result:
                            raise RuntimeError('Missing advanced CEF result ' + wanted + ' ' + result[:400])
                    if count == 17:
                        prefix = 'Untrusted Browser observation:\n'
                        observation, _ = json.JSONDecoder().raw_decode(result.split(prefix, 1)[1])
                        if (observation['url'] != self.server.origin + '/advanced'
                                or 'CEF selection evidence' not in observation['content']):
                            raise RuntimeError('navigate_back did not restore the advanced page')
                core = self.server.core and phase == 'extended'
                if core and count in (1, 9, 10, 11, 12, 14, 15):
                    prefix = 'Untrusted Browser observation:\n'
                    if prefix not in result:
                        raise RuntimeError('Missing core observation ' + str(count) + ' ' + result[:300])
                    state, _ = json.JSONDecoder().raw_decode(result.split(prefix, 1)[1])
                    if count == 1:
                        self.server.tabs.update(original=state['tabId'], fingerprint=state['snapshotFingerprint'])
                    if count == 10:
                        self.server.tabs['opened'] = state['tabId']
                        if state['url'] != self.server.origin + '/other' or state['tabId'] == self.server.tabs['original']:
                            raise RuntimeError('The core tab creation did not select a second tab')
                    if count == 11 and state['tabId'] != self.server.tabs['original']:
                        raise RuntimeError('The core tab selection did not restore the original tab')
                    if count in (9, 12) and len(state['tabs']) != 1:
                        raise RuntimeError('Expected one tab before creation and after closing the second tab')
                    if count in (14, 15) and (state['mode'] != 'full' or state['snapshotFingerprint'].split(':')[0] == self.server.tabs['fingerprint'].split(':')[0]):
                        raise RuntimeError('The recreated worker reused a prior Browser connection')
                if core and count in (4, 7, 13, 16):
                    wanted = {4:'Submitted First', 7:'Submitted Second', 13:'Browser closed.', 16:'Browser closed.'}[count]
                    if wanted not in result:
                        raise RuntimeError('Missing core Browser effect ' + wanted + ' ' + result[:300])
                if not core and phase == 'extended' and count in (6, 7, 8, 11):
                    prefix = 'Untrusted Browser observation:\n'
                    if prefix not in result:
                        raise RuntimeError('CEF navigation did not return an addressed observation')
                    state, _ = json.JSONDecoder().raw_decode(result.split(prefix, 1)[1])
                    expected_path = '/agent' if count == 7 else '/other' if count == 11 else '/second'
                    if state.get('url') != self.server.origin + expected_path or not isinstance(state.get('tabId'), int):
                        raise RuntimeError('CEF navigation or tab selection returned the wrong page')
                    if count == 8:
                        self.server.tabs['original'] = state['tabId']
                    if count == 11:
                        if state['tabId'] == self.server.tabs['original']:
                            raise RuntimeError('Open tab reused the original tab ID')
                        self.server.tabs['opened'] = state['tabId']
                if not core and phase == 'extended' and count in (10, 15, 16):
                    mode = {10:'viewport',15:'full-page',16:'clip'}[count]
                    saved = re.search(r'Saved screenshot: ([^\r\n]+)', result)
                    if not saved:
                        raise RuntimeError('The visible CEF screenshot was not saved')
                    path = Path(saved[1]).resolve(strict=True)
                    if path.name != f'cef-native-{mode}.png' or f'Mode: {mode},' not in result:
                        raise RuntimeError(f'Expected a saved {mode} screenshot, received {result[:450]}')
                    # The packaged launcher can use a verbatim Win32 directory path.
                    if not path.parent.parent.samefile(self.server.data_home / 'browser-artifacts'):
                        raise RuntimeError('The screenshot escaped its private artifact directory')
                    with path.open('rb') as image:
                        if image.read(8) != b'\x89PNG\r\n\x1a\n':
                            raise RuntimeError('The screenshot artifact was not a PNG')
                    self.server.screenshots[mode] = str(path)
                sequences = {
                    'initial': [
                        ('browser_navigate', {'url': self.server.origin + '/agent'}),
                        ('browser_find', {'text': 'Action'}),
                        ('browser_hover', {'target': '#action'}),
                        ('browser_type', {'target': '#field', 'text': 'CEF native'}),
                        ('browser_press', {'key': 'Enter'}),
                        ('browser_wait_for', {'text': 'Submitted CEF native'}),
                        ('browser_find', {'text': 'Submitted CEF native'}),
                    ],
                    'paused': [('browser_press', {'key': 'Enter'})],
                    'resumed': [('browser_find', {'text': 'Submitted CEF native'})],
                    'extended': [
                        ('browser_select_option', {'target': '#plan', 'text': 'Premium'}),
                        ('browser_find', {'text': 'Plan Premium'}),
                        ('browser_click', {'target': '#dialog'}),
                        ('browser_handle_dialog', {'accept': True}),
                        ('browser_wait_for', {'text': 'Dialog accepted'}),
                        ('browser_navigate', {'url': self.server.origin + '/second'}),
                        ('browser_back', {}),
                        ('browser_forward', {}),
                        ('browser_snapshot', {'target': '#second', 'depth': 2, 'boxes': True}),
                        ('browser_screenshot', {'filename': 'cef-native-viewport.png'}),
                        ('browser_open_tab', {'url': self.server.origin + '/other'}),
                        ('browser_switch_tab', {'tab_id': self.server.tabs.get('original', 0)}),
                        ('browser_close_tab', {'tab_id': self.server.tabs.get('opened', 0)}),
                        ('browser_find', {'text': 'CEF second page'}),
                        ('browser_screenshot', {'filename':'cef-native-full-page.png','full_page':True}),
                        ('browser_take_screenshot', {'filename':'cef-native-clip.png','clip':{'x':0,'y':0,'width':64,'height':64}}),
                    ],
                    'advanced': [
                        ('browser_navigate', {'url':self.server.origin + '/advanced'}),
                        ('browser_wait', {'seconds':1}),
                        ('browser_type', {'target':'#advanced-field','text':'Advanced fixture'}),
                        ('browser_press_key', {'key':'Enter'}),
                        ('browser_click_at', {'x':60,'y':30}),
                        ('browser_state', {}),
                        ('browser_drag', {'start_index':self.server.advanced_refs.get('drag',0),'end_index':self.server.advanced_refs.get('drop',0)}),
                        ('browser_drop', {'index':self.server.advanced_refs.get('drop',0),'data':{'text/plain':'CEF drop evidence'}}),
                        ('browser_resize', {'width':480,'height':360}),
                        ('browser_select_text', {'target':'#selection'}),
                        ('browser_scroll_horizontally', {'right':True,'pixels':120}),
                        ('browser_console_messages', {'level':'error'}),
                        ('browser_network_requests', {'static':True}),
                        ('browser_network_request', {'index':self.server.advanced_refs.get('request',0),'part':'response-body'}),
                        ('browser_history_search', {'query':'advanced'}),
                        ('browser_navigate', {'url':self.server.origin + '/second'}),
                        ('browser_navigate_back', {}),
                    ],
                    'connected': [
                        ('browser_navigate', {'url':self.server.origin+'/connected'}),
                        ('browser_upload_file', {'index':self.server.connected_ref,'path':str(self.server.workspace/'first-upload.txt')}),
                        ('browser_wait_for', {'text':'CEF first upload evidence'}),
                        ('browser_file_upload', {'index':self.server.connected_ref,'path':str(self.server.workspace/'second-upload.txt')}),
                        ('browser_wait_for', {'text':'CEF second upload evidence'}),
                        ('browser_page_agent_run', {'task':'Click Confirm connected PageAgent and verify evidence.'}),
                        ('browser_page_agent_status', {}),
                        ('browser_page_agent_status', {}),
                        ('browser_find', {'text':'PageAgent effect verified'}),
                        ('browser_page_agent_run', {'task':'Wait until stopped. Do not click or finish.'}),
                        ('browser_page_agent_status', {}),
                        ('browser_page_agent_stop', {}),
                        ('browser_click', {'target':'#download'}),
                    ],
                    'connected-blocked': [
                        ('browser_upload_file', {'index':self.server.connected_ref,'path':str(self.server.workspace/'first-upload.txt')}),
                    ],
                    'connected-allowed': [('browser_click', {'target':'#download'})],
                    'debug': [
                        ('browser_execute_javascript', {'script':'return document.title;'}),
                        ('browser_evaluate', {'script':'return document.title;'}),
                        ('browser_execute_page_javascript', {'script':'return document.title;'}),
                        ('browser_cdp_command', {'method':'Page.getLayoutMetrics','params':{}}),
                        ('browser_cdp_read_events', {'after_sequence':0,'limit':2}),
                        ('browser_evaluate', {'script':'return document.title;'}),
                    ],
                }
                if core:
                    sequences['extended'] = [
                        ('browser_state', {}),
                        ('browser_fill', {'fields':[{'target':'#field','text':'First'}]}),
                        ('browser_press', {'key':'Enter'}),
                        ('browser_find', {'text':'Submitted First'}),
                        ('browser_fill_form', {'fields':[{'target':'#field','text':'Second'}]}),
                        ('browser_press', {'key':'Enter'}),
                        ('browser_find', {'text':'Submitted Second'}),
                        ('browser_scroll', {'down':True, 'pixels':160}),
                        ('browser_tabs', {'action':'list'}),
                        ('browser_tabs', {'action':'new', 'url':self.server.origin + '/other'}),
                        ('browser_tabs', {'action':'select', 'index':self.server.tabs.get('original', 0)}),
                        ('browser_tabs', {'action':'close', 'index':self.server.tabs.get('opened', 0)}),
                        ('browser_close', {}),
                        ('browser_navigate', {'url':self.server.origin + '/agent'}),
                        ('browser_state', {}),
                        ('browser_close', {}),
                    ]
                sequence = sequences[phase]
                if count > len(sequence):
                    raise RuntimeError('The model fixture received an extra request')
                if count:
                    if phase == 'debug' and count == 6:
                        pass
                    elif phase == 'connected-blocked':
                        if 'upload' not in result.lower() or 'block' not in result.lower():
                            raise RuntimeError('Blocked Browser uploads were not refused ' + result[:500])
                    elif phase == 'paused':
                        if 'user took over' not in result.lower():
                            raise RuntimeError('The paused Browser action was not rejected')
                    elif not result or any(error in result.lower() for error in (
                        'browser action failed', 'operation is unavailable', 'browser tool canceled',
                        'no matching accessibility nodes', 'browser tool arguments',
                    )):
                        raise RuntimeError('CEF tool did not return a successful result ' + result[:500])
                    if phase == 'initial' and count == 1:
                        page = lab_fixture.observation(result)
                        labels = [re.sub(r'^\[\d+\] ', '', line) for line in page['content'].splitlines()]
                        if labels.count('Action') != 1 or 'Pending' not in labels:
                            raise RuntimeError('The initial snapshot must show the button once and retain the status')
                    if phase == 'initial' and count == 2 and 'Action' not in result:
                        raise RuntimeError('Find did not return the Action control')
                    if count == len(sequence) and 'Submitted CEF native' not in result and phase not in ('paused', 'extended', 'advanced', 'connected', 'connected-blocked', 'connected-allowed', 'debug'):
                        raise RuntimeError('The form submission was not observed')
                    if not core and phase == 'extended' and count == 5:
                        verify_text_wait(body['messages'], 'Dialog accepted')
                    if not core and phase == 'extended' and count in (2, 9, 14):
                        expected = {2:'Plan Premium',9:'CEF second page',14:'CEF second page'}[count]
                        if expected not in result:
                            raise RuntimeError('The extended CEF tool result was not observed ' + expected)
                if count < len(sequence):
                    name, args = sequence[count]
                    if name not in names:
                        raise RuntimeError('Missing CEF tool ' + name)
                    action = {'role': 'assistant', 'tool_calls': [{
                        'index': 0, 'id': 'cef-' + phase + '-' + str(count), 'type': 'function',
                        'function': {'name': name, 'arguments': json.dumps(args)},
                    }]}
                    self.server.calls.append(name)
                else:
                    milestone = {'initial': 'Hydra CEF P0 finished', 'paused': 'Hydra CEF paused',
                                 'resumed': 'Hydra CEF resumed', 'extended': 'Hydra CEF extended finished',
                                 'advanced':'Hydra CEF advanced finished','connected':'Hydra CEF connected finished',
                                 'connected-blocked':'Hydra CEF connected blocked','connected-allowed':'Hydra CEF connected downloaded',
                                 'debug':'Hydra CEF debug approved reads finished'}[phase]
                    if phase == 'resumed' and self.server.extended:
                        milestone += '\nHydra CEF extended available'
                    if phase == 'resumed' and self.server.advanced:
                        milestone += '\nHydra CEF advanced available'
                    if phase == 'resumed' and self.server.connected:
                        milestone += '\nHydra CEF connected available'
                    if phase == 'resumed' and self.server.lab:
                        milestone += '\nHydra CEF lab available'
                    if phase == 'resumed' and self.server.debug:
                        milestone += '\nHydra CEF debug available'
                self.server.phases[phase] = count + 1
            payload = ''
            for delta, reason in ((action or {'role': 'assistant', 'content': milestone}, None),
                                  ({}, 'tool_calls' if action else 'stop')):
                payload += 'data: ' + json.dumps({
                    'id': 'cef-fixture', 'model': body.get('model', 'fixture-text'),
                    'object': 'chat.completion.chunk', 'created': 0,
                    'choices': [{'index': 0, 'delta': delta, 'finish_reason': reason}],
                }) + '\n\n'
            if action and browser_call:
                self.server.sent = time.monotonic()
            self.reply(200, (payload + 'data: [DONE]\n\n').encode(), 'text/event-stream')
        except Exception as error:
            self.server.failure = str(error)
            self.reply(500, str(error).encode(), 'text/plain')


def process_image(pid):
    kernel = ctypes.WinDLL('kernel32', use_last_error=True)
    kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    process = kernel.OpenProcess(0x1000, False, pid)
    if not process:
        return None
    try:
        path, size = ctypes.create_unicode_buffer(32768), wintypes.DWORD(32768)
        if not kernel.QueryFullProcessImageNameW(process, 0, path, ctypes.byref(size)):
            return None
        return Path(path.value).name
    finally:
        kernel.CloseHandle(process)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--desktop', type=Path, required=True)
    parser.add_argument('--host', type=Path)
    parser.add_argument('--frontend', type=Path)
    parser.add_argument('--packaged', action='store_true', help='Start the Desktop using its adjacent native package descriptor')
    parser.add_argument('--worker', type=Path, required=True)
    parser.add_argument('--temporary-root', type=Path, required=True)
    scenario = parser.add_mutually_exclusive_group()
    scenario.add_argument('--core', action='store_true', help='Also verify both form tools, scrolling, tab inventory and connection recreation')
    scenario.add_argument('--extended', action='store_true', help='Also verify dropdown, dialog, history, scoped snapshot, screenshot and multiple tabs')
    scenario.add_argument('--advanced', action='store_true', help='Also verify remaining interaction, diagnostics and local history tools')
    scenario.add_argument('--connected', action='store_true', help='Also verify upload aliases, PageAgent callbacks, stopping and blocked transfers')
    scenario.add_argument('--lab', action='store_true', help='Also verify delegated Browser tab ownership, issued refs and structured evidence reports')
    scenario.add_argument('--debug', action='store_true', help='Explicitly enable local script/CDP reads and approve five requests in the private fixture UI')
    args = parser.parse_args()
    if sys.platform != 'win32':
        parser.error('This CEF fixture requires Windows x64')
    for key, value in vars(args).items():
        if isinstance(value, Path):
            setattr(args, key, value.resolve(strict=True))
    if args.packaged:
        if args.host or args.frontend or not (args.desktop.parent / 'hydra-native.json').is_file():
            parser.error('Packaged mode requires the native descriptor and no separate --host or --frontend')
    elif not args.host or not args.frontend or not args.frontend.is_dir():
        parser.error('Specify --host and --frontend for an unpackaged Desktop')
    if not args.temporary_root.is_dir():
        parser.error('Temporary root must be an existing directory')
    for binary in filter(None, (args.desktop, args.host, args.worker)):
        if not binary.is_file():
            parser.error('Executables must be regular files')
    helpers = REPOSITORY / 'packages/experimental/browser-lab/tests/cef-desktop-site-permissions.py'
    spec = importlib.util.spec_from_file_location('cef_desktop_fixture', helpers)
    helper = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    windows = helper.worker_fixture.Windows()
    job = helper.Job()
    directory = Path(tempfile.mkdtemp(prefix='hcf-rust-', dir=args.temporary_root)).resolve(strict=True)
    report = {'status': 'failed', 'home': str(directory), 'desktop': windows.desktop_name, 'nodeOnPath': False}
    process, readers = None, []
    stdout, stderr, images = [], [], set()
    private_windows = set()
    monitor_stop = threading.Event()
    with ThreadingHTTPServer(('127.0.0.1', 0), Fixture) as server:
        server.origin = 'http://127.0.0.1:' + str(server.server_port)
        server.phases, server.calls, server.receipts = {}, [], []
        lab_fixture.setup(server, args.lab)
        server.extended, server.tabs, server.data_home = args.extended or args.core, {}, directory / 'hydra'
        server.core = args.core
        server.advanced, server.advanced_refs = args.advanced, {}
        server.connected, server.connected_ref, server.pageagent_actions = args.connected, 0, []
        server.debug, server.debug_results = args.debug, []
        server.workspace, server.download_requests = directory / 'workspace', 0
        server.screenshots = {}
        server.rounds = []
        server.failure, server.lock = None, threading.Lock()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            helper.prepare_standard_user_home(directory, args.temporary_root)
            server.workspace.mkdir()
            for name,content in (('first-upload.txt','CEF first upload evidence'),('second-upload.txt','CEF second upload evidence')):
                (server.workspace/name).write_text(content,encoding='utf8')
            environment = {key: value for key, value in os.environ.items() if key.upper() in {
                'SYSTEMROOT', 'WINDIR', 'COMSPEC', 'PATHEXT', 'LANG', 'LC_ALL', 'TZ',
            }}
            for key, child in {
                'HOME': 'user', 'USERPROFILE': 'user', 'APPDATA': 'user/roaming',
                'LOCALAPPDATA': 'user/local', 'HYDRA_HOME': 'hydra', 'HYDRA_AGENTS_HOME': 'agents',
                'AGENTS_HOME': 'agents', 'TEMP': 'tmp', 'TMP': 'tmp', 'TMPDIR': 'tmp', 'PATH': 'empty-path',
            }.items():
                path = directory / child
                path.mkdir(parents=True, exist_ok=True)
                environment[key] = str(path)
            environment.update({
                'HYDRA_TELEMETRY_DISABLED': '1', 'CI': '1',
                'HYDRA_RUST_CEF_WORKER': str(args.worker), 'HYDRA_DESKTOP_NODE': str(directory / 'no-node.exe'),
                'HYDRA_DESKTOP_BROWSER_FIXTURE': server.origin + '/',
                **({'HYDRA_DESKTOP_BROWSER_FIXTURE_WORKSPACE':str(server.workspace)} if args.connected else {}),
                'HYDRA_DESKTOP_BROWSER_COOKIE_PHASE': 'cef-agent',
                'HYDRA_DESKTOP_BROWSER_SMOKE_HIDDEN': '0',
                'HYDRA_CEF_LAB_FIXTURE_ORIGIN': server.origin,
                'HYDRA_RUST_CHAT_FROM_SETTINGS': '1', 'HYDRA_PERMISSION_MODE': 'workspace-write' if args.debug else 'danger-full-access',
                'HYDRA_RUST_CHAT_ENDPOINT': server.origin + '/v1/chat/completions',
                'HYDRA_RUST_CHAT_MODEL': 'fixture-text',
            })
            settings = {'plugins': {'enabled': {
                'hydra-native:session-title-first-prompt-llm': False,
                'hydra-native:session-title-all-prompts-llm': False,
            }}, 'browser-electron': {'browserPermissions': {'browsing': 'allow', 'uploads': 'allow' if args.connected else 'block', 'downloads': 'block'},
                                       'historyAccessPolicy':'allow','downloadPolicy':'block','askWhereToSave':False,
                                       'browserLabEnabled':args.lab,'experimentalScriptExecution':args.debug,
                                       'fullCdpAccessAllowed':args.debug,'fullCdpAccess':args.debug,
                                       'downloadDirectory':str(directory/'downloads')}}
            (directory / 'hydra/settings.yaml').write_text(json.dumps(settings) + '\n', encoding='utf8')
            command = [str(args.desktop)]
            if not args.packaged:
                command.extend(['--rust-host', str(args.host), str(args.frontend)])
            command.append('--smoke-browser')
            server.started = time.monotonic()
            process = helper.worker_fixture.PrivateProcess(command, directory, environment, windows.desktop_name,
                                                           before_resume=job.assign, standard_user=True)
            process.stdin.close()
            report.update(pid=process.pid, standardUser=process.standard_user, privilegesReduced=process.privileges_reduced)

            def read(stream, target):
                for line in stream:
                    if len(target) < 8_000:
                        target.append(line)

            def monitor():
                try:
                    while not monitor_stop.wait(.05):
                        members = set(job.members())
                        if windows.inventory(process.pid):
                            private_windows.add(process.pid)
                        for pid in members:
                            name = process_image(pid)
                            if name:
                                images.add(name)
                                if name.lower() in ('node.exe', 'node', 'electron.exe'):
                                    server.failure = 'A forbidden runtime started in the application Job'

                        @windows.callback
                        def current_desktop(handle, _context):
                            pid = wintypes.DWORD()
                            windows.api.GetWindowThreadProcessId(handle, ctypes.byref(pid))
                            if pid.value in members and windows.api.IsWindowVisible(handle):
                                server.failure = 'The application exposed a window on the input desktop'
                            return True

                        windows.api.EnumWindows(current_desktop, 0)
                except Exception as error:
                    server.failure = 'Native process monitor failed ' + str(error)

            readers = [threading.Thread(target=read, args=(process.stdout, stdout), daemon=True),
                       threading.Thread(target=read, args=(process.stderr, stderr), daemon=True),
                       threading.Thread(target=monitor, daemon=True)]
            for reader in readers:
                reader.start()
            deadline = time.monotonic() + (150 if args.advanced or args.connected or args.lab or args.debug else 90)
            while process.poll() is None and time.monotonic() < deadline and not server.failure:
                time.sleep(.05)
            if server.failure:
                raise RuntimeError(server.failure)
            if process.poll() is None:
                raise RuntimeError('Native CEF smoke exceeded its timeout')
            report['exitCode'] = process.wait(5)
            for reader in readers[:2]:
                reader.join(timeout=5)
            if any(reader.is_alive() for reader in readers[:2]):
                raise RuntimeError('Native Desktop output pipes did not close after exit')
            if report['exitCode'] != 0 or 'native Browser pane navigated isolated tabs' not in ''.join(stdout):
                raise RuntimeError('Desktop smoke failed ' + ''.join(stdout)[-2000:] + ''.join(stderr)[-2000:])
            expected = ['browser_navigate', 'browser_find', 'browser_hover', 'browser_type', 'browser_press',
                        'browser_wait_for', 'browser_find', 'browser_press', 'browser_find']
            phases = {'initial': 8, 'paused': 2, 'resumed': 2}
            if args.core:
                expected += ['browser_state','browser_fill','browser_press','browser_find','browser_fill_form',
                             'browser_press','browser_find','browser_scroll','browser_tabs','browser_tabs',
                             'browser_tabs','browser_tabs','browser_close','browser_navigate','browser_state','browser_close']
                phases['extended'] = 17
            if args.extended:
                expected += ['browser_select_option','browser_find','browser_click','browser_handle_dialog','browser_wait_for',
                             'browser_navigate','browser_back','browser_forward','browser_snapshot','browser_screenshot',
                             'browser_open_tab','browser_switch_tab','browser_close_tab','browser_find','browser_screenshot','browser_take_screenshot']
                phases['extended'] = 17
                if set(server.screenshots) != {'viewport','clip','full-page'}:
                    raise RuntimeError('The extended smoke did not save its screenshot')
            if args.advanced:
                expected += ['browser_navigate','browser_wait','browser_type','browser_press_key','browser_click_at',
                             'browser_state','browser_drag','browser_drop','browser_resize','browser_select_text','browser_scroll_horizontally',
                             'browser_console_messages','browser_network_requests','browser_network_request',
                             'browser_history_search','browser_navigate','browser_navigate_back']
                phases['advanced'] = 18
                from urllib.parse import parse_qs, urlsplit
                receipts = [parse_qs(urlsplit(item).query) for item in server.receipts]
                def received(kind, **fields):
                    return any(item.get('kind') == [kind] and all(item.get(key) == [str(value)] for key,value in fields.items()) for item in receipts)
                required = [
                    received('advanced-click', trusted='true'),
                    received('advanced-enter', trusted='true', value='Advanced fixture'),
                    received('advanced-drop', trusted='true', value='CEF drag evidence'),
                    received('advanced-drop', trusted='true', value='CEF drop evidence'),
                    received('advanced-resize', width=480, height=360),
                    received('advanced-selection', value='CEF selection evidence'),
                    any(item.get('kind') == ['advanced-horizontal'] and float(item.get('left',['0'])[0]) > 0 for item in receipts),
                ]
                if not all(required):
                    raise RuntimeError('Missing advanced page effects ' + json.dumps(required) + ' ' + json.dumps(server.receipts))
            if args.connected:
                expected += ['browser_navigate','browser_upload_file','browser_wait_for','browser_file_upload',
                             'browser_wait_for','browser_page_agent_run','browser_page_agent_status','browser_page_agent_status',
                             'browser_find','browser_page_agent_run','browser_page_agent_status','browser_page_agent_stop',
                             'browser_click','browser_upload_file','browser_click']
                phases.update(connected=14, **{'connected-blocked':2,'connected-allowed':2})
                from urllib.parse import parse_qs, urlsplit
                uploads = [parse_qs(urlsplit(item).query) for item in server.receipts if 'kind=connected-upload' in item]
                if len(uploads) != 2 or {(item.get('name',[''])[0],item.get('text',[''])[0],item.get('trusted',[''])[0]) for item in uploads} != {
                    ('first-upload.txt','CEF first upload evidence','true'),('second-upload.txt','CEF second upload evidence','true')}:
                    raise RuntimeError('The upload aliases did not deliver exactly the approved file bytes ' + json.dumps(uploads))
                if '/event?kind=connected-pageagent&trusted=true' not in server.receipts or not {'click_element_by_index','done'} <= set(server.pageagent_actions):
                    raise RuntimeError('PageAgent did not execute and verify its native effect')
                if server.download_requests != 2 or any((directory/'downloads').rglob('*')):
                    raise RuntimeError('The download attempts did not use their private destination')
                server.download_evidence = connected_downloads(server, True)
            if args.debug:
                expected += ['browser_execute_javascript','browser_evaluate','browser_execute_page_javascript',
                             'browser_cdp_command','browser_cdp_read_events','browser_evaluate']
                phases['debug'] = 7
                if len(server.debug_results) != 6:
                    raise RuntimeError('The debug approvals did not produce exactly six results')
            if args.lab:
                expected += ['browser_navigate', 'browser_task']
                phases['lab'] = 3
                report['browserLab'] = lab_fixture.verify(server)
            if server.calls != expected or server.phases != phases:
                raise RuntimeError('CEF tool call order or completion phases were incomplete')
            if not {'/event?kind=hover&trusted=true', '/event?kind=enter&trusted=true'} <= set(server.receipts):
                raise RuntimeError('The page did not receive trusted pointer and keyboard events')
            if args.worker.name.lower() not in {name.lower() for name in images}:
                raise RuntimeError('The CEF worker was not observed in the owned application Job')
            if process.pid not in private_windows:
                raise RuntimeError('The Desktop window was not observed on the private desktop')
            idle_deadline = time.monotonic() + 5
            while job.members() and time.monotonic() < idle_deadline:
                time.sleep(.05)
            if job.members():
                raise RuntimeError('Native CEF retained processes after normal Desktop exit')
            monitor_stop.set()
            readers[2].join(timeout=5)
            if server.failure:
                raise RuntimeError(server.failure)
            limits = helper.Limits()
            if not job.api.QueryInformationJobObject(job.handle, 9, ctypes.byref(limits), ctypes.sizeof(limits), None):
                raise ctypes.WinError(ctypes.get_last_error())
            if len(server.rounds) != len(server.calls):
                raise RuntimeError('Missing a Browser tool response in model requests')
            report.update(status='passed', calls=server.calls, pageReceipts=server.receipts,
                          packaged=args.packaged, rounds=server.rounds, peakJobCommitBytes=limits.peak_job,
                          processImages=sorted(images), remainingProcesses=[], takeover=True, privateDesktopWindow=True,
                          extended=args.extended, core=args.core, advanced=args.advanced, connected=args.connected, lab=args.lab,
                          pageAgentActions=server.pageagent_actions, downloadRequests=server.download_requests,
                          downloadEvidence=getattr(server,'download_evidence',None),
                          debug=args.debug, debugResults=server.debug_results,
                          screenshots=server.screenshots)
        except Exception as error:
            report.update(error=str(error), calls=server.calls, pageReceipts=server.receipts,
                          labCalls=server.lab_calls, labResults=server.lab_results,
                          processImages=sorted(images))
        finally:
            monitor_stop.set()
            if len(readers) == 3:
                readers[2].join(timeout=5)
            job.close()
            if process is not None:
                if process.poll() is None:
                    process.wait(5)
                for reader in readers:
                    reader.join(timeout=5)
                for stream in (process.stdin, process.stdout, process.stderr):
                    if not stream.closed:
                        stream.close()
                process.release()
            windows.close()
            server.shutdown()
            thread.join(timeout=5)
            (directory / 'stdout.log').write_text(''.join(stdout), encoding='utf8')
            (directory / 'stderr.log').write_text(''.join(stderr), encoding='utf8')
            (directory / 'receipt.json').write_text(json.dumps(report, indent=2) + '\n', encoding='utf8')
    print(json.dumps(report, indent=2))
    return 0 if report['status'] == 'passed' else 1


if __name__ == '__main__':
    raise SystemExit(main())
