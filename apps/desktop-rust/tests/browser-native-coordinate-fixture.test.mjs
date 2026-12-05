// HTTP and page-fixture checks only. Actual WebView2 input needs the matching native smoke.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { test } from 'node:test'
import vm from 'node:vm'
import { coordinateFixture } from './fixtures/browser-native-coordinate-server.mjs'

async function start(t) {
  const fixture = coordinateFixture()
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const post = (path, value) => fetch(base + path, { method: 'POST', body: JSON.stringify(value) })
  const model = (phase, text = 'Clicked element', callId = 'coordinate-' + phase + '-0') => post('/v1/chat/completions', {
    model: 'fixture', tools: ['browser_navigate', 'browser_wait_for', 'browser_screenshot', 'browser_click_at'].map(name => ({ function: { name } })),
    messages: [{ role: 'user', content: 'COORDINATE ' + phase }, { role: 'tool', tool_call_id: callId, content: text }],
  })
  const setup = async () => {
    for (const text of ['start', 'Navigated', 'Wait completed']) assert.equal((await model('setup', text)).status, 200)
    assert.equal((await post('/coordinate/register', { tabId: 91, document: 8, personal: 92 })).status, 200)
  }
  const action = async response => {
    assert.equal(response.status, 200)
    const body = await response.text()
    const message = body.split('\n').filter(line => line.startsWith('data: {')).map(line => JSON.parse(line.slice(6)))
      .flatMap(chunk => chunk.choices[0].delta.tool_calls ?? [])[0]
    return { name: message.function.name, args: JSON.parse(message.function.arguments) }
  }
  return { fixture, base, post, model, setup, action }
}

test('coordinate pages parse and right-click keeps the default contextmenu path available for native acceptance', async t => {
  const { base } = await start(t)
  for (const path of ['/coordinate/agent', '/coordinate/new', '/coordinate/frame']) {
    const html = await (await fetch(base + path)).text()
    new vm.Script(html.slice(html.indexOf('<script>') + 8, html.lastIndexOf('</script>')))
    if (path !== '/coordinate/frame') assert.match(html, /if\(type!=="contextmenu"\)e\.preventDefault\(\)/u)
  }
})

test('coordinate model calls pin one tab and preserve screenshot parameters and button/count semantics', async t => {
  const { model, setup, action } = await start(t)
  await setup()
  assert.deepEqual(await action(await model('visual')), { name: 'browser_screenshot', args: { filename: 'coordinate-reference.png' } })
  const visualText = mode => 'Browser screenshot of tab [91] at /coordinate/agent. Mode: ' + mode
    + '\nCSS viewport: 800x600. PNG pixel (u,v) maps to viewport CSS (60 + u × 32/64, 55 + v × 20/40).'
  assert.deepEqual(await action(await model('visual', visualText('viewport'), 'coordinate-visual-0')),
    { name: 'browser_screenshot', args: { filename: 'coordinate-canvas.png', clip: { x: 60, y: 55, width: 32, height: 20 } } })
  assert.deepEqual(await action(await model('visual', visualText('clip'), 'coordinate-visual-1')),
    { name: 'browser_screenshot', args: { filename: 'coordinate-document.png', full_page: true } })
  assert.equal((await model('visual', visualText('full-page'), 'coordinate-visual-2')).status, 200)
  for (const [phase, button, count] of [['left', 'left', 1], ['double', 'left', 2], ['triple', 'left', 3], ['middle', 'middle', 1], ['right', 'right', 1]]) {
    assert.deepEqual(await action(await model(phase)), {
      name: 'browser_click_at', args: { x: phase === 'left' ? 80.5 : 80, y: phase === 'left' ? 80.75 : 80, button, click_count: count, tab_id: 91 },
    })
  }
})

test('a personal document or untrusted event cannot satisfy the coordinate page receipts', async t => {
  const { fixture, post, setup } = await start(t)
  await setup()
  assert.equal((await post('/coordinate/receipt', { path: '/coordinate/personal', event: 'canvas', trusted: true, button: 0, detail: 1 })).status, 500)
  assert.throws(() => fixture.check())
})

test('native refusal and replacement documents must be observed explicitly', async t => {
  const { fixture, post, model, setup } = await start(t)
  await setup()
  await model('frame')
  assert.equal((await model('frame', 'Clicked element')).status, 500)
  assert.throws(() => fixture.check())
  const response = await post('/coordinate/verify', { phase: 'document', tabId: 91, personal: 92, document: 8 })
  assert.equal(response.status, 500)
})

test('a document replacement cannot receive old-document pointer input', async t => {
  const { post, model, setup } = await start(t)
  await setup()
  await model('document')
  const receipt = await post('/coordinate/receipt', { path: '/coordinate/new', event: 'new-pointer-up', trusted: true })
  assert.equal(receipt.status, 500)
  assert.match(await receipt.text(), /previous document reached the replacement/u)
})

test('takeover cannot release the held native pointer before the assigned tab acknowledgement', async t => {
  const { post, base, model, setup } = await start(t)
  await setup()
  assert.equal((await fetch(base + '/coordinate/hold')).status, 204)
  assert.equal((await post('/coordinate/mode', { value: 'hold' })).status, 200)
  const held = fetch(base + '/coordinate/hold')
  for (let count = 0; count < 30; count++) {
    if ((await (await fetch(base + '/coordinate/pending')).json()).held) break
    await new Promise(resolve => setTimeout(resolve, 10))
  }
  assert.equal((await post('/coordinate/release', { tabId: 91 })).status, 500)
  assert.equal((await post('/coordinate/verify', { phase: 'takeover', tabId: 91, personal: 92, document: 9 })).status, 200)
  const release = post('/coordinate/release', { tabId: 91 })
  assert.equal((await (await fetch(base + '/coordinate/pending')).json()).held, true)
  assert.equal((await model('pending')).status, 200)
  assert.equal((await model('pending', 'The user took over this Browser')).status, 200)
  assert.equal((await release).status, 200)
  assert.equal((await held).status, 200)
})
