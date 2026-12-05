// HTTP protocol checks only; these do not establish native trusted input or run an app.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import test from 'node:test'
import vm from 'node:vm'
import { mkdtempSync, realpathSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { observeDropSession, observeProductSpool } from './browser-native-drop-smoke.mjs'
import { dropFixture } from './fixtures/browser-native-drop-server.mjs'

async function start(t) {
  const approved = [{ path: '/private/first.bin', name: 'first.bin', contents: Buffer.from([0, 255, 1]) },
    { path: '/private/second.txt', name: 'second.txt', contents: Buffer.from('second') }]
  const fixture = dropFixture({ approved, revokedPath: '/private/revoked.txt', plainText: 'expected text' })
  fixture.server.listen(0, '127.0.0.1'); await once(fixture.server, 'listening')
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const post = (path, value) => fetch(base + path, { method: 'POST', body: JSON.stringify(value) })
  const model = (goal, output = '[320]<button> Fixture drop target') => post('/v1/chat/completions', {
    model: 'fixture', tools: ['browser_navigate', 'browser_snapshot', 'browser_drop', 'browser_wait_for'].map(name => ({ function: { name } })),
    messages: [{ role: 'user', content: goal }, { role: 'tool', content: output }],
  })
  const setup = async () => {
    for (let index = 0; index < 4; index++) assert.equal((await model('Drop fixture open')).status, 200)
    const registered = await post('/drop/register', { tabId: 91 }); assert.deepEqual(await registered.json(), { registered: true })
  }
  const receipt = { path: '/drop/agent', target: 'target', generation: 1, trusted: true, text: '', types: ['Files'],
    files: approved.map(file => ({ name: file.name, type: '', base64: file.contents.toString('base64') })) }
  return { fixture, base, post, model, setup, receipt }
}

test('manifest exposes only disposable paths to loopback renderer origins and pages parse', async t => {
  const { fixture, base } = await start(t)
  const origin = 'http://127.0.0.1:62341'
  const response = await fetch(base + '/drop/manifest', { headers: { Origin: origin } })
  assert.equal(response.headers.get('access-control-allow-origin'), origin)
  assert.deepEqual(await response.json(), { approvedPaths: ['/private/first.bin', '/private/second.txt'], revokedPath: '/private/revoked.txt', plainText: 'expected text' })
  assert.equal((await fetch(base + '/drop/manifest', { headers: { Origin: 'https://example.test' } })).headers.get('access-control-allow-origin'), null)
  const html = await (await fetch(base + '/drop/agent')).text()
  new vm.Script(html.slice(html.indexOf('<script>') + 8, html.lastIndexOf('</script>')))
  assert.throws(() => fixture.check())
})

test('wrong original bytes cannot produce accepted file-drop evidence', async t => {
  const { fixture, model, setup, post, receipt } = await start(t)
  await setup(); await model('Drop approved files')
  const corrupted = structuredClone(receipt); corrupted.files[0].base64 = Buffer.from('changed').toString('base64')
  assert.equal((await post('/drop/receipt', corrupted)).status, 500)
  assert.throws(() => fixture.check())
})

test('a personal document cannot satisfy assigned-tab drop receipt checks', async t => {
  const { fixture, model, setup, post, receipt } = await start(t)
  await setup(); await model('Drop approved files')
  assert.equal((await post('/drop/receipt', { ...receipt, path: '/drop/personal' })).status, 500)
  assert.throws(() => fixture.check(), /personal or foreign document/u)
})

test('an untrusted event on the assigned document cannot satisfy native input proof', async t => {
  const { fixture, model, setup, post, receipt } = await start(t)
  await setup(); await model('Drop approved files')
  assert.equal((await post('/drop/receipt', { ...receipt, trusted: false })).status, 500)
  assert.throws(() => fixture.check(), /trusted native input/u)
})

test('text payload receipts must retain exact MIME text and no files', async t => {
  const { fixture, model, setup, post, receipt } = await start(t)
  await setup(); await model('Drop approved files')
  assert.equal((await post('/drop/receipt', receipt)).status, 200)
  await model('Drop plain text')
  assert.equal((await post('/drop/receipt', { ...receipt, files: [], types: ['text/plain'], text: 'wrong text' })).status, 500)
  assert.throws(() => fixture.check())
})

test('a different MIME type cannot replace the supported plain-text payload', async t => {
  const { fixture, model, setup, post, receipt } = await start(t)
  await setup(); await model('Drop approved files')
  assert.equal((await post('/drop/receipt', receipt)).status, 200)
  await model('Drop plain text')
  assert.equal((await post('/drop/receipt', { ...receipt, files: [], types: ['text/html'], text: 'expected text' })).status, 500)
  assert.throws(() => fixture.check())
})

test('an unsupported action is not mistaken for policy denial', async t => {
  const { fixture, model, setup } = await start(t)
  await setup(); await model('Drop blocked files'); await model('Drop blocked files')
  assert.equal((await model('Drop blocked files', 'Unknown action drop')).status, 500)
  assert.throws(() => fixture.check())
})

test('stale-element control preserves the old ref until replacement is acknowledged', async t => {
  const { fixture, base, model, setup, post } = await start(t)
  await setup(); await model('Drop stale element')
  const control = await fetch(base + '/drop/control?page=' + encodeURIComponent('/drop/agent'))
  const reader = control.body.getReader(); await reader.read()
  const pending = model('Drop stale element')
  const replacement = await reader.read()
  assert.match(new TextDecoder().decode(replacement.value), /"replace":true/u)
  assert.deepEqual(await (await post('/drop/replaced', { page: '/drop/agent', generation: 2 })).json(), { replaced: true })
  const action = await (await pending).text()
  assert.ok(action.includes('browser_drop') && action.includes('tab_id') && action.includes('320'))
  assert.equal((await model('Drop stale element', 'Observe the page again')).status, 200)
  await reader.cancel()
  assert.throws(() => fixture.check())
})


test('the driver requires an existing empty product spool before outer fixture cleanup', t => {
  const home = realpathSync(mkdtempSync(join(tmpdir(), 'hydra-drop-teardown-test ')))
  t.after(() => rmSync(home, { recursive: true }))
  assert.throws(() => observeProductSpool(home))
  const spool = join(home, 'browser-fixture', 'upload-spool')
  mkdirSync(spool, { recursive: true })
  assert.deepEqual(observeProductSpool(home), { productSpoolEmptyBeforeProfileRemoval: true })
  mkdirSync(join(spool, 'run-leftover'))
  assert.throws(() => observeProductSpool(home), /retained entries/u)
})


test('the driver compares each model-visible result and failure flag to durable session replay', t => {
  const home = mkdtempSync(join(tmpdir(), 'hydra-drop-log-test '))
  t.after(() => rmSync(home, { recursive: true }))
  const sessions = join(home, 'sessions')
  mkdirSync(sessions)
  const file = join(sessions, 'drop.jsonl')
  const dropResults = new Map([['drop-assigned-tab', { text: 'Observe the page again', isError: true }]])
  const result = {
    type: 'tool/result',
    data: { message: { source: { callId: 'drop-assigned-tab' }, content: [{
      type: 'tool-result', toolCallId: 'drop-assigned-tab', isError: true,
      content: [{ type: 'text', text: 'Observe the page again' }],
    }] } },
  }
  writeFileSync(file, JSON.stringify(result) + '\n')
  assert.deepEqual(observeDropSession(home, dropResults), { dropResultsReplayed: 1 })
  result.data.message.content[0].isError = false
  writeFileSync(file, JSON.stringify(result) + '\n')
  assert.throws(() => observeDropSession(home, dropResults), /differs from the model input/u)
  result.data.message.source.callId = 'another-call'
  writeFileSync(file, JSON.stringify(result) + '\n')
  assert.throws(() => observeDropSession(home, dropResults), /missing from the durable log/u)
})
