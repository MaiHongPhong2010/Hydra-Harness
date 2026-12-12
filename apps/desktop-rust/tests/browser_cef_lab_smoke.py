"""Loopback model sequence for an owned CEF Browser child and verified report."""

import json
import time


PROMPT = 'Test the delegated native CEF Browser.'
VALUE = 'CEF lab child'
SUMMARY = 'Verified Submitted CEF lab child in the assigned Browser tab.'
CHILD_CALLS = ['browser_tab'] * 5 + ['structured_output']
PAGE = b'''<!doctype html><title>Hydra CEF delegated fixture</title>
<form id="lab-form"><label for="lab-field">Name</label><input id="lab-field">
<button type="submit">Submit</button></form><output id="lab-result">Pending</output>
<script>
document.getElementById('lab-field').onkeydown=event=>{
  if(event.key==='Enter')void fetch('/event?'+new URLSearchParams({kind:'lab-enter',trusted:event.isTrusted,value:event.target.value}),{cache:'no-store'});
};
document.getElementById('lab-form').onsubmit=event=>{
  event.preventDefault();document.getElementById('lab-result').textContent='Submitted '+document.getElementById('lab-field').value;
};
</script>'''


def setup(server, enabled):
    """Install counters independently of the ordinary Browser smoke phases."""
    server.lab = enabled
    server.lab_calls = []
    server.lab_results = []
    server.lab_rounds = []
    server.lab_state = {'childStep': 0}
    server.lab_report = None


def text(body, role):
    value = next((item.get('content', '') for item in reversed(body['messages'])
                  if item.get('role') == role), '')
    return value if isinstance(value, str) else json.dumps(value, ensure_ascii=False)


def observation(result):
    prefix = 'Untrusted Browser observation:\n'
    data = result.split(prefix, 1)[1] if prefix in result else result
    value, _ = json.JSONDecoder().raw_decode(data)
    if not isinstance(value, dict):
        raise RuntimeError('The delegated Browser result must be an object')
    return value


def send(handler, body, action=None, milestone='CEF child complete'):
    delta = {'role': 'assistant', 'content': milestone}
    if action is not None:
        name, arguments, call = action
        delta = {'role': 'assistant', 'tool_calls': [{
            'index': 0, 'id': call, 'type': 'function',
            'function': {'name': name, 'arguments': json.dumps(arguments)},
        }]}
    payload = ''
    for item, finish in ((delta, None), ({}, 'tool_calls' if action else 'stop')):
        payload += 'data: ' + json.dumps({
            'id': 'cef-lab-fixture', 'model': body.get('model', 'fixture-text'),
            'object': 'chat.completion.chunk', 'created': 0,
            'choices': [{'index': 0, 'delta': item, 'finish_reason': finish}],
        }) + '\n\n'
    handler.reply(200, (payload + 'data: [DONE]\n\n').encode(), 'text/event-stream')


def handle(handler, body, names, received):
    """Return whether the request belongs to this fixture's parent or child."""
    server = handler.server
    if not server.lab:
        return False
    if 'browser_tab' in names:
        child(handler, body, names, received)
        return True
    if PROMPT not in text(body, 'user'):
        return False
    if 'browser_task' not in names or 'browser_tab' in names or 'structured_output' in names:
        raise RuntimeError('Only the parent must receive browser_task before delegation')
    step = server.phases.get('lab', 0)
    result = text(body, 'tool')
    if step:
        server.rounds.append({
            'tool': ['browser_navigate', 'browser_task'][step - 1],
            'phase': 'lab', 'resultChars': len(result),
            'elapsedMs': round(1000 * (received - server.lab_parent_sent), 2),
            'sinceLaunchMs': round(1000 * (received - server.started), 2),
        })
    if step == 0:
        action = ('browser_navigate', {'url': server.origin + '/lab'}, 'cef-lab-parent-page')
    elif step == 1:
        state = observation(result)
        if state.get('url') != server.origin + '/lab' or not isinstance(state.get('tabId'), int):
            raise RuntimeError('The Browser parent did not navigate to its assigned page')
        server.lab_state['tabId'] = state['tabId']
        action = ('browser_task', {
            'goal': 'Enter CEF lab child into Name, press Enter and report verified submission evidence.',
            'tabId': state['tabId'],
        }, 'cef-lab-parent-task')
    elif step == 2:
        report = observation(result)
        if (report.get('status') != 'completed' or report.get('tabId') != server.lab_state['tabId']
                or report.get('summary') != SUMMARY):
            raise RuntimeError('The Browser child did not return its completed parent report ' + result[:500])
        evidence = report.get('evidence', [])
        if (len(evidence) != 1 or evidence[0].get('url') != server.origin + '/lab'
                or not evidence[0].get('verifiedAt') or 'Submitted CEF lab child' not in json.dumps(evidence)):
            raise RuntimeError('The parent report did not include freshly verified assigned-tab evidence')
        if server.lab_calls != CHILD_CALLS:
            raise RuntimeError('The delegated child used an unexpected tool sequence ' + repr(server.lab_calls))
        server.lab_report = report
        action = None
    else:
        raise RuntimeError('The Browser parent continued after its verified task report')
    server.phases['lab'] = step + 1
    if action:
        server.calls.append(action[0])
        server.lab_parent_sent = time.monotonic()
    send(handler, body, action, 'Hydra CEF lab finished')
    return True


def child(handler, body, names, received):
    server = handler.server
    if names != {'browser_tab', 'structured_output'}:
        raise RuntimeError('The delegated child received tools outside browser_tab and structured_output ' + repr(sorted(names)))
    structured = next(tool['function']['parameters'] for tool in body['tools']
                      if tool['function']['name'] == 'structured_output')
    if not {'status', 'summary', 'evidenceIds'} <= set(structured.get('required', [])):
        raise RuntimeError('The Browser child did not receive the required structured report schema')
    step = server.lab_state['childStep']
    if step >= len(CHILD_CALLS):
        raise RuntimeError('The structured Browser report caused another child model request')
    result = text(body, 'tool')
    if step:
        server.lab_rounds.append({
            'operation': ['observe', 'type', 'press', 'find', 'evidence'][step - 1],
            'resultChars': len(result),
            'elapsedMs': round(1000 * (received - server.lab_child_sent), 2),
        })
        value = observation(result)
        if value.get('tabId', server.lab_state['tabId']) != server.lab_state['tabId']:
            raise RuntimeError('The Browser child observed a different tab')
        server.lab_results.append(value)
        if step == 1:
            fields = [entry for region in value.get('regions', []) for entry in region.get('text', [])
                      if entry.get('role') == 'textbox' and entry.get('ref')]
            if len(fields) != 1 or fields[0].get('text') != 'Name':
                raise RuntimeError('The assigned page did not issue its Name field reference ' + result[:600])
            server.lab_state['field'] = fields[0]['ref']
        if step == 4:
            regions = value.get('regions', [])
            if (value.get('truncated') or value.get('status') == 'pending'
                    or not regions or 'Submitted CEF lab child' not in json.dumps(regions)):
                raise RuntimeError('The child did not observe the submitted page result ' + result[:600])
            server.lab_state['region'] = regions[0]['key']
        if step == 5:
            if not isinstance(value.get('id'), str):
                raise RuntimeError('The Browser did not issue an evidence ID')
            server.lab_state['evidence'] = value['id']
    field = server.lab_state.get('field', '')
    sequence = [
        ('browser_tab', {'operation': 'observe'}),
        ('browser_tab', {'operation': 'type', 'ref': field, 'value': VALUE}),
        ('browser_tab', {'operation': 'press', 'value': 'Enter'}),
        ('browser_tab', {'operation': 'find', 'query': 'Submitted CEF lab child'}),
        ('browser_tab', {'operation': 'evidence', 'region': server.lab_state.get('region', '')}),
        ('structured_output', {'status': 'completed', 'summary': SUMMARY,
                               'evidenceIds': [server.lab_state.get('evidence', '')], 'screenshotIds': []}),
    ]
    if step >= len(sequence):
        raise RuntimeError('The structured Browser report caused another child model request')
    name, arguments = sequence[step]
    server.lab_calls.append(name)
    server.lab_state['childStep'] = step + 1
    server.lab_child_sent = time.monotonic()
    send(handler, body, (name, arguments, 'cef-lab-child-' + str(step)))


def verify(server):
    """Require the child loop, parent result and page's trusted submit event."""
    if (server.phases.get('lab') != 3 or server.lab_calls != CHILD_CALLS or server.lab_report is None):
        raise RuntimeError('The delegated CEF Browser did not complete both conversations')
    if '/event?kind=lab-enter&trusted=true&value=CEF+lab+child' not in server.receipts:
        raise RuntimeError('The assigned Browser page did not receive its trusted Enter key')
    return {'childCalls': server.lab_calls, 'childResults': server.lab_results,
            'childRounds': server.lab_rounds, 'report': server.lab_report}
