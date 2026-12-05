// Fixture protocol checks; these do not start Hydra or prove WebView2 behavior.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { test } from 'node:test'
import vm from 'node:vm'
import { resizeFixture } from './fixtures/browser-native-resize-server.mjs'

async function start(t) {
  const fixture = resizeFixture()
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const post = (path, data) => fetch(base + path, { method: 'POST', body: JSON.stringify(data) })
  const receipt = (name, width, height) => post('/resize/receipt', { name, width, height })
  return { fixture, base, post, receipt }
}

test('native resize page scripts parse without external origins', async t => {
  const { base } = await start(t)
  for (const path of ['agent', 'personal', 'new']) {
    const html = await (await fetch(base + '/resize/' + path)).text()
    new vm.Script(html.slice(html.indexOf('<script>') + 8, html.lastIndexOf('</script>')))
    assert.ok(!html.includes('https://'))
  }
})

test('a wrong tab or untrusted coordinate click cannot pass independent resize receipts', async t => {
  const { post, receipt, fixture } = await start(t)
  await receipt('agent', 700, 400)
  await receipt('personal', 700, 400)
  assert.equal((await post('/resize/bind', { tabId: 9, personal: 10 })).status, 200)
  assert.equal((await post('/resize/click', { name: 'agent', x: 1230, y: 630, trusted: false })).status, 500)
  assert.equal((await post('/resize/verify', { phase: 'large', tabId: 10, personal: 10 })).status, 500)
  assert.throws(() => fixture.check())
})

test('a replacement controller cannot inherit the prior override or replace the original tab id', async t => {
  const { post, receipt, fixture } = await start(t)
  await receipt('agent', 700, 400)
  await receipt('personal', 700, 400)
  await post('/resize/bind', { tabId: 9, personal: 10 })
  await receipt('new', 800, 600)
  assert.equal((await post('/resize/finished', { closed: 9, tabId: 11, personal: 10 })).status, 500)
  assert.throws(() => fixture.check())
})

for (const interrupted of [true,false]) test('the complete resize fixture accounts for an '+(interrupted?'interrupted':'already confirmed')+' resize before its alert', async t => {
  const { post, receipt, fixture } = await start(t)
  const tools = ['browser_navigate', 'browser_wait_for', 'browser_resize', 'browser_screenshot', 'browser_click_at','browser_handle_dialog'].map(name => ({ function: { name } }))
  const model = async (phase, text) => {
    const response = await post('/v1/chat/completions', { model: 'fixture', tools, messages: [
      { role: 'user', content: 'RESIZE ' + phase },
      ...text === undefined ? [] : [{ role: 'tool', tool_call_id: 'resize-' + phase + '-0', content: text }],
    ] })
    assert.equal(response.status, 200, await response.text())
  }
  const verify = async phase => assert.equal((await post('/resize/verify', { phase, tabId: 9, personal: 10 })).status, 200)
  for (const text of [undefined, 'Navigated', 'Wait completed']) await model('setup', text)
  await receipt('agent', 700, 400)
  await receipt('personal', 700, 400)
  await post('/resize/bind', { tabId: 9, personal: 10 })
  await model('large'); await receipt('agent', 1600, 900); await model('large', 'Resized viewport to 1600 × 900'); await verify('large')
  await model('image'); await model('image', 'Browser screenshot\nCSS viewport: 1600x900. PNG pixel (u,v) maps to viewport CSS (0 + u × 1600/1000, 0 + v × 900/563).'); await verify('image')
  await model('click'); await post('/resize/click', { name: 'agent', x: 1230, y: 630, trusted: true }); await model('click', 'Clicked element'); await verify('click')
  await model('small'); await receipt('agent', 360, 640); await model('small', 'Resized viewport to 360 × 640'); await verify('small')
  await model('alert');await receipt('agent',1000,700);await post('/resize/dialog',{value:'opened'});await model('alert',interrupted?'Viewport resize opened a JavaScript dialog':'Resized viewport to 1000 × 700');await verify('alert')
  await model('dismiss');await post('/resize/dialog',{value:'resumed'});await receipt('agent',interrupted?360:1000,interrupted?640:700);await model('dismiss','Dismissed dialog');await verify('dismiss')
  await model('cancel');await receipt('agent',1100,750);await post('/resize/dialog',{value:'opened'});await model('cancel','Viewport resize opened a JavaScript dialog');await verify('cancel')
  await post('/resize/dialog',{value:'resumed'})
  await receipt('agent', 700, 400); await verify('takeover')
  await model('paused'); await model('paused', 'The user took over'); await verify('paused')
  await model('returned'); await receipt('agent', 800, 600); await model('returned', 'Resized viewport to 800 × 600'); await verify('returned')
  for (const text of [undefined, 'Navigated', 'Wait completed']) await model('reopen', text)
  await receipt('new', 700, 400)
  assert.equal((await post('/resize/finished', { closed: 9, tabId: 11, personal: 10 })).status, 200)
  assert.equal(fixture.check().takeoverViewportRestored, true)
  assert.equal(fixture.check().resizeDialogInterruptedConfirmation,interrupted)
  assert.equal(fixture.toolResults.size, 9)
})
