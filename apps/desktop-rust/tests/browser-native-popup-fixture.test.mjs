import assert from 'node:assert/strict'
import test from 'node:test'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { parsePopupTabs, popupFixture } from './fixtures/browser-native-popups.mjs'

const tabs = value => ({ content: value.map(tab => `[${tab.id}] ${tab.active ? '(active) ' : ''}Agent fixture — http://127.0.0.1:5000/agent (complete)`).join('\n') })
const root = { id: 4, active: true }

test('Popup fixture reads actual rendered tab lines including a loading child', () => {
  assert.deepEqual(parsePopupTabs('[2] (active) Agent fixture — http://127.0.0.1:57638/agent (complete)\n[3]  — about:blank (loading)'), [
    { id: 2, active: true, title: 'Agent fixture', url: 'http://127.0.0.1:57638/agent', status: 'complete' },
    { id: 3, active: false, title: '', url: 'about:blank', status: 'loading' },
  ])
  assert.throws(() => parsePopupTabs('[{"id":2,"active":true}]'), /model-visible browser_tabs/u)
  assert.throws(() => parsePopupTabs('[2] Agent fixture — about:blank (loading)'), /1/u)
})

test('Popup fixture identifies the default Windows failure after the actual click result', () => {
  const fixture = popupFixture()
  fixture.observe(0, tabs([root]))
  fixture.observe(1, { content: 'Clicked element' })
  assert.throws(() => fixture.observe(2, tabs([root])), /Expected a same-origin popup after the trusted Agent input/u)
})

test('Popup fixture rejects changed assignment and profile transfer', () => {
  const fixture = popupFixture()
  fixture.observe(0, tabs([root]))
  fixture.observe(1, { content: 'Opened background popup tab 5' })
  assert.throws(() => fixture.observe(2, tabs([{ ...root, active: false }, { id: 5, active: true }])), /changed the Agent assignment/u)
  assert.throws(() => fixture.headers({ url: '/agent', headers: { cookie: 'popup-scope=personal' } }, false), /personal profile/u)
  assert.throws(() => fixture.headers({ url: '/history-personal?popup-check=1', headers: { cookie: 'popup-scope=agent' } }, true), /personal profile cookie/u)
  assert.deepEqual(fixture.actions().filter(([name]) => name === 'browser_click').map(([, args]) => args.target),
    ['#popup-link', '#child-apply', '#prepare-key-popup', '#blocked-popup'])
})

test('Popup fixture CORS binds one loopback shell origin and fixed JSON preflights', async () => {
  const fixture = popupFixture()
  const server = createServer((request, response) => { void fixture.handle(request, response).catch(error => { response.writeHead(500).end(String(error)) }) })
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  const base = 'http://127.0.0.1:' + server.address().port
  const origin = base === 'http://127.0.0.1:5000' ? 'http://127.0.0.1:5001' : 'http://127.0.0.1:5000'
  try {
    assert.equal((await fetch(base + '/popup/stage')).status, 403)
    const observed = await fetch(base + '/popup/stage', { headers: { Origin: origin } })
    assert.equal(observed.status, 200)
    assert.equal(observed.headers.get('access-control-allow-origin'), origin)
    const options = await fetch(base + '/popup/selected', { method: 'OPTIONS', headers: {
      Origin: origin, 'Access-Control-Request-Method': 'POST', 'Access-Control-Request-Headers': 'content-type',
    } })
    assert.equal(options.status, 204)
    assert.equal(options.headers.get('access-control-allow-origin'), origin)
    assert.equal(options.headers.get('access-control-allow-methods'), 'POST')
    assert.equal(options.headers.get('access-control-allow-headers'), 'content-type')
    assert.equal(options.headers.get('access-control-allow-credentials'), null)
    for (const headers of [
      { Origin: 'http://localhost:5000' }, { Origin: base }, { Origin: origin + '/' },
      { Origin: 'http://127.0.0.1:5002' },
      { Origin: origin, Authorization: 'fixture-only' }, { Origin: origin, Cookie: 'fixture-only' },
    ]) {
      const denied = await fetch(base + '/popup/stage', { headers })
      assert.equal(denied.status, 403)
      assert.equal(denied.headers.get('access-control-allow-origin'), null)
    }
    const extra = await fetch(base + '/popup/rendered', { method: 'OPTIONS', headers: {
      Origin: origin, 'Access-Control-Request-Method': 'POST', 'Access-Control-Request-Headers': 'content-type,authorization',
    } })
    assert.equal(extra.status, 403)
    const deletion = await fetch(base + '/popup/rendered', { method: 'OPTIONS', headers: {
      Origin: origin, 'Access-Control-Request-Method': 'DELETE', 'Access-Control-Request-Headers': 'content-type',
    } })
    assert.equal(deletion.status, 403)
    const nonJson = await fetch(base + '/popup/selected', { method: 'POST', headers: { Origin: origin }, body: '{}' })
    assert.equal(nonJson.status, 403)
  } finally {
    server.closeAllConnections(); await new Promise(resolve => server.close(resolve)); await fixture.close()
  }
})

test('Popup policy accepts a compact completed wait only for the exact foreign tab', async () => {
  const fixture = popupFixture({ policy: true })
  await fixture.start()
  try {
    fixture.observe(0, tabs([root]))
    const destination = fixture.foreignBase() + 'popup-explicit'
    const row = `[5] (active) Explicit foreign page — ${destination} (complete)`
    fixture.observe(15, { content: `[4] Agent fixture — http://127.0.0.1:5000/agent (complete)\n${row}` })
    const compact = `Wait completed\n\nOpen tabs:\n- ${row}\nSnapshot tab: [5]\n(Compact snapshot after the action.)`
    fixture.observe(16, { content: compact })
    for (const changed of [compact.replace('Wait completed', 'Action failed'), compact.replaceAll('[5]', '[6]'),
      compact.replace(destination, fixture.foreignBase() + 'wrong-page'), compact.replace('(complete)', '(loading)')]) {
      assert.throws(() => fixture.observe(16, { content: changed }))
    }
    await fetch(fixture.foreignBase() + 'popup-foreign')
    assert.equal(fixture.diagnostics().foreignRequests, 1)
    assert.deepEqual(fixture.diagnostics().foreignObservedRequests, [
      { method: 'GET', path: '/popup-foreign', explicitApprovalAccepted: false },
    ])
  } finally { await fixture.close() }
})
