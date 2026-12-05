// Protocol checks do not execute WebView2, native subscriptions or a model.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import vm from 'node:vm'
import { NETWORK_PHASES, networkFixture } from './fixtures/browser-native-network-server.mjs'

async function start(t) {
  const fixture = networkFixture()
  for (const server of [fixture.server, fixture.foreign]) { server.listen(0, '127.0.0.1'); await once(server, 'listening') }
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const foreign = 'http://127.0.0.1:' + fixture.foreign.address().port
  const post = (path, value) => fetch(base + path, { method: 'POST', body: JSON.stringify(value) })
  const tools = ['browser_navigate', 'browser_wait_for', 'browser_snapshot', 'browser_state', 'browser_click', 'browser_network_requests', 'browser_network_request'].map(name => ({ function: { name } }))
  const model = (phase, seq, text) => post('/v1/chat/completions', { model: 'fixture', tools, messages: [
    { role: 'user', content: 'NETWORK ' + phase },
    ...text === undefined ? [] : [{ role: 'tool', tool_call_id: 'network-' + phase + '-' + (seq - 1), content: text }],
  ] })
  const setup = async () => {
    for (const [seq, text] of [[0, undefined], [1, 'Navigated'], [2, 'Wait completed']]) assert.equal((await model('setup', seq, text)).status, 200)
    assert.equal((await post('/network/bind', { tabId: 9, personal: 10, document: 7 })).status, 200)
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
  return { fixture, base, post, model, setup, observe }
}

test('network fixture pages and shell script parse without opening a browser', async t => {
  const { base } = await start(t)
  for (const path of ['/network/agent', '/network/personal', '/network/frame?run=1']) {
    const html = await (await fetch(base + path)).text()
    new vm.Script(html.slice(html.indexOf('<script>') + 8, html.lastIndexOf('</script>')))
  }
  new vm.Script(await readFile(new URL('../src/browser_platform_network_smoke.js', import.meta.url), 'utf8'))
})

for (const trusted of [true, false]) test('a complete protocol replay requires trusted input: ' + trusted, async t => {
  const { fixture, base, post, model, setup, observe } = await start(t)
  await setup()
  await fetch(base + '/network/personal-api')
  for (const phase of NETWORK_PHASES.slice(1)) {
    let texts
    if (phase.startsWith('collect')) { await observe(phase, trusted); texts = ['[4]<button> Fetch network fixture', 'Clicked element', 'Wait completed'] }
    else if (phase === 'navigate') texts = ['Navigated', 'Wait completed']
    else if (['list', 'filtered', 'listnew', 'listreturned'].includes(phase)) texts = ['[' + (phase === 'listnew' ? 43 : phase === 'listreturned' ? 44 : 42) + '] POST ' + base + '/network/api 200']
    else if (phase === 'headers') texts = [JSON.stringify({ index: 42, method: 'POST', url: base + '/network/api', status: 200,
      requestHeaders: { accept: 'application/json', 'content-type': 'text/plain' }, responseHeaders: { 'content-type': 'application/json', 'cache-control': 'no-store' } })]
    else if (phase === 'request') texts = ['{"accept":"application/json","content-type":"text/plain"}']
    else if (phase === 'response') texts = ['{"content-type":"application/json","cache-control":"no-store"}']
    else if (phase.startsWith('body')) texts = ['Network body inspection is unavailable.']
    else if (phase === 'paused') texts = ['The user took over this Browser.']
    else texts = ['Action failed: Request is unavailable or expired.']
    assert.equal((await model(phase, 0)).status, 200)
    for (const [seq, text] of texts.entries()) assert.equal((await model(phase, seq + 1, text)).status, 200)
    assert.equal((await post('/network/verify', { phase, tabId: 9, personal: 10,
      document: NETWORK_PHASES.indexOf(phase) >= NETWORK_PHASES.indexOf('navigate') ? 8 : 7 })).status, 200)
  }
  assert.equal((await post('/network/finished', { tabId: 9, personal: 10 })).status, 200)
  if (!trusted) { assert.throws(() => fixture.check(), /trusted events/u); return }
  const proof = fixture.check()
  assert.equal(proof.modelRequests, 42); assert.equal(proof.mainRequests, 3)
  assert.equal(proof.childFrameRequests, 3); assert.equal(proof.foreignOriginRequests, 3)
  assert.equal(fixture.toolResults.size, 25)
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
