// Protocol checks do not execute WebView2, native subscriptions or a model.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import vm from 'node:vm'
import { NETWORK_PHASES, NETWORK_LIFECYCLE_PHASES, NETWORK_SESSION_PHASES, networkFixture } from './fixtures/browser-native-network-server.mjs'
import { networkTransport } from './fixtures/browser-native-network-transport.mjs'
import { sessionAbortProof } from './fixtures/browser-native-network-session-log.mjs'

async function start(t, lifecycle = false, sessionCancel = false) {
  const transportSecret = '8'.repeat(64)
  let abortedEvents
  const fixture = networkFixture({ lifecycle, sessionCancel, transportSecret,
    observeAbort: target => abortedEvents && sessionAbortProof(abortedEvents, target) })
  for (const server of [fixture.server, fixture.foreign]) { server.listen(0, '127.0.0.1'); await once(server, 'listening') }
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const foreign = 'http://127.0.0.1:' + fixture.foreign.address().port
  const post = (path, value) => fetch(base + path, { method: 'POST', body: JSON.stringify(value) })
  const transport = reports => fetch(base + '/network/transport', { method: 'POST',
    headers: { authorization: 'Bearer ' + transportSecret }, body: JSON.stringify({ reports }) })
  const tools = ['browser_navigate', 'browser_wait_for', 'browser_snapshot', 'browser_state', 'browser_click', 'browser_network_requests', 'browser_network_request'].map(name => ({ function: { name } }))
  const model = (phase, seq, text) => post('/v1/chat/completions', { model: 'fixture', tools, messages: [
    { role: 'user', content: 'NETWORK ' + phase },
    ...phase === 'aftersession' && seq === 0 ? [{ role: 'tool', tool_call_id: 'network-pendingsession-0', content: 'Error: browser action cancelled' }] : [],
    ...text === undefined ? [] : [{ role: 'tool', tool_call_id: 'network-' + phase + '-' + (seq - 1), content: text }],
  ] })
  const setup = async () => {
    for (const [seq, text] of [[0, undefined], [1, 'Navigated'], [2, 'Wait completed']]) assert.equal((await model('setup', seq, text)).status, 200)
    assert.equal((await post('/network/bind', { tabId: 9, personal: 10, document: 7, sessionId: 'fixture-session' })).status, 200)
  }
  const observe = async (phase, trusted = true) => {
    for (const event of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
      assert.equal((await post('/network/page-input', { document: phase === 'collect' ? '' : '?document=2', event,
        target: 'fetch', trusted, x: 50, y: 50, focus: true, visibility: 'visible', ready: 'complete', rect: { x: 0, y: 0, width: 100, height: 100 } })).status, 200)
    }
    assert.equal((await fetch(base + '/network/api?private=fixture-private-query', { method: 'POST',
      headers: { Authorization: 'fixture-private-authorization', 'X-Fixture-Private': 'fixture-private-authorization' }, body: 'fixture-private-request-body' })).status, 200)
    assert.equal((await fetch(base + '/network/frame-api')).status, 200)
    assert.equal((await fetch(foreign + '/network/foreign-api')).status, 200)
  }
  return { fixture, base, post, model, setup, observe, transport, abort() { abortedEvents = abortEvents() } }
}

function abortEvents() {
  return [{ type: 'session', id: 'fixture-session' },
    { type: 'tool/call', seq: 21, data: { turn: 4, name: 'browser_network_request', callId: 'network-pendingsession-0', arguments: { tab_id: 9, index: 44 } } },
    { type: 'tool/result', seq: 22, data: { turn: 4, message: { source: { callId: 'network-pendingsession-0' }, content: [{ type: 'tool-result', toolCallId: 'network-pendingsession-0', isError: true, content: [{ type: 'text', text: 'Error: browser action cancelled' }] }] } } },
    { type: 'turn/end', seq: 23, data: { turn: 4, reason: { kind: 'aborted', reason: { kind: 'user' } } } }]
}

test('network fixture pages and shell script parse without opening a browser', async t => {
  const { base } = await start(t)
  for (const path of ['/network/agent', '/network/personal', '/network/frame?run=1']) {
    const html = await (await fetch(base + path)).text()
    new vm.Script(html.slice(html.indexOf('<script>') + 8, html.lastIndexOf('</script>')))
  }
  new vm.Script(await readFile(new URL('../src/browser_platform_network_smoke.js', import.meta.url), 'utf8'))
})

for (const [trusted, lifecycle, sessionCancel] of [[true, false, false], [false, false, false], [true, true, false], [true, false, true]]) test('network protocol replay, trusted=' + trusted + ', lifecycle=' + lifecycle + ', session=' + sessionCancel, async t => {
  const { fixture, base, post, model, setup, observe, transport, abort } = await start(t, lifecycle, sessionCancel)
  await setup()
  await fetch(base + '/network/personal-api')
  for (const phase of [...NETWORK_PHASES.slice(1), ...lifecycle ? NETWORK_LIFECYCLE_PHASES : sessionCancel ? NETWORK_SESSION_PHASES : []]) {
    let held
    const operation = phase.startsWith('pending') ? phase.slice(7) : undefined
    if (operation) {
      const armed = post('/network/lifecycle', { action: 'arm', operation })
      if (operation === 'replace') {
        for (let attempt = 0; attempt < 100; attempt++) {
          const command = await (await transport([])).json()
          if (command.operation) { assert.equal(command.operation, 'prepare'); break }
          await new Promise(resolve => setTimeout(resolve, 1))
        }
        assert.equal((await transport([{ kind: 'replacement-ready' }])).status, 200)
      }
      assert.equal((await armed).status, 200)
      held = fetch(base + '/network/read-barrier')
      for (let attempt = 0; attempt < 100 && !(await (await fetch(base + '/network/status')).json()).readPending; attempt++) await new Promise(resolve => setTimeout(resolve, 1))
      assert.equal((await (await fetch(base + '/network/status')).json()).readPending, true)
      if (!['takeover', 'session'].includes(operation)) {
        assert.equal((await post('/network/lifecycle', { action: 'intervene', operation })).status, 200)
        assert.deepEqual(await (await transport([])).json(), { operation })
      }
    }
    let texts
    if (phase.startsWith('collect')) { await observe(phase, trusted); texts = ['[4]<button> Fetch network fixture', 'Clicked element', 'Wait completed'] }
    else if (phase === 'navigate') texts = ['Navigated', 'Wait completed']
    else if (phase.startsWith('list') || phase === 'filtered') texts = ['[' + (phase === 'listafterreplace' ? 46 : phase === 'listafterhold' ? 45 : phase === 'listnew' ? 43 : phase === 'listreturned' ? 44 : 42) + '] POST ' + base + '/network/api 200']
    else if (['headers', 'aftercancel', 'headersafterreplace', 'aftersession'].includes(phase)) texts = [JSON.stringify({ index: 42, method: 'POST', url: base + '/network/api', status: 200,
      requestHeaders: { accept: 'application/json', 'content-type': 'text/plain' }, responseHeaders: { 'content-type': 'application/json', 'cache-control': 'no-store' } })]
    else if (phase === 'request') texts = ['{"accept":"application/json","content-type":"text/plain"}']
    else if (phase === 'response') texts = ['{"content-type":"application/json","cache-control":"no-store"}']
    else if (phase.startsWith('body')) texts = ['Network body inspection is unavailable.']
    else if (phase === 'paused') texts = ['The user took over this Browser.']
    else if (phase === 'pendingcancel') texts = ['Browser action cancelled']
    else if (phase === 'pendingtakeover') texts = ['The user took over this Browser.']
    else if (phase === 'pendingreplace') texts = ['The Agent Browser connection has closed']
    else if (phase === 'pendingsession') texts = []
    else texts = ['Action failed: Request is unavailable or expired.']
    assert.equal((await model(phase, 0)).status, 200)
    for (const [seq, text] of texts.entries()) assert.equal((await model(phase, seq + 1, text)).status, 200)
    if (operation === 'session') {
      assert.equal((await post('/network/session-cancelled', { sessionId: 'fixture-session', accepted: true })).status, 200)
      assert.equal((await transport([{ kind: 'session-cancel-requested', callId: 7 }, { kind: 'session-cancel-refused', callId: 7, error: 'Browser action cancelled' }])).status, 200)
      abort()
      assert.equal((await (await fetch(base + '/network/status')).json()).sessionProof.userAbortedTurn, true)
    }
    assert.equal((await post('/network/verify', { phase, tabId: 9, personal: 10,
      document: [...NETWORK_LIFECYCLE_PHASES, ...NETWORK_SESSION_PHASES].includes(phase) || NETWORK_PHASES.indexOf(phase) >= NETWORK_PHASES.indexOf('navigate') ? 8 : 7 })).status, 200)
    if (operation) {
      if (!['takeover', 'session'].includes(operation)) assert.equal((await transport(operation === 'cancel' ? [{ kind: 'revoked-read', error: 'Browser action cancelled' }]
        : [{ kind: 'old-connection-closed' }, { kind: 'revoked-read', error: 'The Agent Browser connection has closed' }])).status, 200)
      assert.equal((await post('/network/lifecycle', { action: 'release', operation })).status, 200)
      assert.equal((await held).status, 200)
    }
  }
  assert.equal((await post('/network/finished', { tabId: 9, personal: 10 })).status, 200)
  if (!trusted) { assert.throws(() => fixture.check(), /trusted events/u); return }
  const proof = fixture.check()
  assert.equal(proof.modelRequests, lifecycle ? 68 : sessionCancel ? 45 : 42); assert.equal(proof.mainRequests, lifecycle ? 5 : 3)
  assert.equal(proof.childFrameRequests, lifecycle ? 5 : 3); assert.equal(proof.foreignOriginRequests, lifecycle ? 5 : 3)
  assert.equal(fixture.toolResults.size, lifecycle ? 40 : sessionCancel ? 27 : 25)
})

for (const value of ['fixture-private-query', 'fixture-private-authorization', 'frame-api', 'foreign-api', 'personal-api']) {
  test('network model receipt rejects a private or foreign field: ' + value, async t => {
    const { fixture, model, setup } = await start(t)
    await setup()
    assert.equal((await model('list', 0)).status, 200)
    assert.equal((await model('list', 1, '[1] POST https://fixture.test/' + value + ' 200')).status, 500)
    assert.throws(() => fixture.check())
  })
}

test('body refusal cannot be replaced by a successful payload and navigation must change the document', async t => {
  const { fixture, post, model, setup } = await start(t)
  await setup()
  await model('bodyresponse', 0)
  assert.equal((await model('bodyresponse', 1, '{"public":true}')).status, 500)
  assert.equal((await post('/network/verify', { phase: 'navigate', tabId: 9, personal: 10, document: 7 })).status, 500)
  assert.throws(() => fixture.check())
})

test('failed page readiness collects one owned snapshot and retains its primary failure', async t => {
  const { fixture, model, setup } = await start(t)
  await setup()
  await model('collect', 0)
  await model('collect', 1, '[4]<button> Fetch network fixture')
  await model('collect', 2, 'Clicked element')
  const diagnostic = await model('collect', 3, 'Action failed: Timed out waiting for the page condition.')
  assert.equal(diagnostic.status, 200)
  assert.match(await diagnostic.text(), /browser_state/u)
  const final = await model('collect', 4, 'Fresh owned document: Network fetching')
  assert.equal(final.status, 200)
  assert.doesNotMatch(await final.text(), /Network collect complete/u)
  assert.equal(fixture.diagnostic().states.collect, 'Fresh owned document: Network fetching')
  assert.throws(() => fixture.check(), /Network collect wait failed/u)
})

test('a held read cannot be released before the model receives its refusal', async t => {
  const { fixture, base, post, setup } = await start(t, true)
  await setup()
  assert.equal((await post('/network/lifecycle', { action: 'arm', operation: 'cancel' })).status, 200)
  const held = fetch(base + '/network/read-barrier')
  t.after(() => held.catch(() => {}))
  for (let attempt = 0; attempt < 100 && !(await (await fetch(base + '/network/status')).json()).readPending; attempt++) await new Promise(resolve => setTimeout(resolve, 1))
  assert.equal((await post('/network/lifecycle', { action: 'release', operation: 'cancel' })).status, 500)
  assert.throws(() => fixture.check(), /model must receive the refusal/u)
})

test('trusted transport preserves the fixed cancel id and fences old completion across replacement', () => {
  const sent = [], delivered = [], reports = []
  const transport = networkTransport(message => sent.push(message), message => delivered.push(message), report => reports.push(report))
  const settings = { ownerSession: 'fixture-owned-session' }
  const line = (connectionId, value) => ({ type: 'hydra-browser-line', connectionId, line: JSON.stringify(value) })
  assert.equal(transport.ready, false)
  transport.outgoing({ type: 'hydra-browser-connect', connectionId: 'old', settings })
  assert.equal(transport.ready, false)
  transport.incoming(line('old', { event: 'ready' }))
  assert.equal(transport.ready, true)
  transport.outgoing(line('old', { id: 7, method: 'network_request', args: { index: 4, tabId: 3 } }))
  transport.intervene('cancel')
  assert.deepEqual(JSON.parse(sent.at(-1).line), { method: 'cancel_browser_call', args: { id: 7 } })
  transport.incoming(line('old', { id: 7, ok: false, error: 'Browser action cancelled' }))
  transport.intervene('prepare')
  const replacement = sent.at(-1)
  assert.equal(replacement.type, 'hydra-browser-connect'); assert.equal(replacement.settings, settings)
  assert.notEqual(replacement.connectionId, 'old')
  transport.incoming(line(replacement.connectionId, { event: 'ready' }))
  assert.equal(sent.at(-1), replacement)
  transport.outgoing(line('old', { id: 8, method: 'network_request', args: { index: 4, tabId: 3 } }))
  transport.intervene('replace')
  assert.deepEqual(sent.at(-1), { type: 'hydra-browser-disconnect', connectionId: 'old' })
  const before = delivered.length
  transport.incoming({ type: 'hydra-browser-close', connectionId: 'old' })
  assert.equal(delivered.length, before)
  transport.incoming(line('old', { id: 8, ok: false, error: 'The Agent Browser connection has closed' }))
  transport.outgoing(line('old', { id: 9, method: 'network_request', args: { index: 4, tabId: 3 } }))
  assert.equal(sent.at(-1).connectionId, replacement.connectionId)
  transport.incoming(line(replacement.connectionId, { id: 9, ok: true, result: { success: false } }))
  assert.equal(delivered.at(-1).connectionId, 'old')
  transport.incoming({ type: 'hydra-browser-close', connectionId: replacement.connectionId })
  assert.deepEqual(delivered.at(-1), { type: 'hydra-browser-close', connectionId: 'old' })
  assert.deepEqual(reports.map(report => report.kind), ['revoked-read', 'replacement-ready', 'old-connection-closed', 'revoked-read'])
})

test('trusted transport rejects successful evidence from a cancelled native read', () => {
  const transport = networkTransport(() => {}, () => {}, () => {})
  transport.outgoing({ type: 'hydra-browser-connect', connectionId: 'old', settings: {} })
  transport.outgoing({ type: 'hydra-browser-line', connectionId: 'old', line: JSON.stringify({ id: 7, method: 'network_requests' }) })
  transport.intervene('cancel')
  assert.throws(() => transport.incoming({ type: 'hydra-browser-line', connectionId: 'old',
    line: JSON.stringify({ id: 7, ok: true, result: { message: 'Retired evidence' } }) }), /revoked native read returned evidence/u)
})

test('session mode only observes the normal Host cancel and never injects a native command', () => {
  const sent = [], reports = []
  const transport = networkTransport(message => sent.push(message), () => {}, report => reports.push(report), { passive: true })
  const frame = value => ({ type: 'hydra-browser-line', connectionId: 'original', line: JSON.stringify(value) })
  transport.outgoing({ type: 'hydra-browser-connect', connectionId: 'original', settings: {} })
  transport.outgoing(frame({ id: 7, method: 'network_request' }))
  for (const operation of ['prepare', 'cancel', 'replace']) assert.throws(() => transport.intervene(operation), /cannot inject/u)
  assert.equal(sent.length, 2)
  const cancel = frame({ method: 'cancel_browser_call', args: { id: 7 } })
  transport.outgoing(cancel)
  assert.deepEqual(sent.at(-1), cancel)
  transport.incoming(frame({ id: 7, ok: false, error: 'Browser action cancelled' }))
  assert.deepEqual(reports, [{ kind: 'session-cancel-requested', callId: 7 }, { kind: 'session-cancel-refused', callId: 7, error: 'Browser action cancelled' }])
  transport.outgoing(frame({ method: 'cancel_browser_call', args: {} }))
  assert.equal(reports.length, 2)
})
