// These checks validate the loopback fixture; WebView2 acceptance runs in browser-native-ownership-smoke.mjs.
import assert from 'node:assert/strict'
import { once } from 'node:events'
import test from 'node:test'
import { ownershipFixture } from './fixtures/browser-native-ownership-server.mjs'

async function start(t) {
  const fixture = ownershipFixture()
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  t.after(() => fixture.close())
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const post = (path, value) => fetch(base + path, { method: 'POST', body: JSON.stringify(value) })
  const model = async (role, phase, result) => {
    const response = await post('/chat/completions', {
      model: 'loopback', tools: ['browser_navigate', 'browser_wait_for', 'browser_type', 'browser_click']
        .map(name => ({ function: { name } })),
      messages: [{ role: 'user', content: 'OWNERSHIP ' + role + ' ' + phase },
        ...(result === undefined ? [] : [{ role: 'tool', content: result }])],
    })
    return { status: response.status, text: await response.text() }
  }
  return { fixture, base, post, model }
}

test('loopback protocol checks exact source receipts, captured tab ids and held takeover ordering', async t => {
  const { fixture, base, post, model } = await start(t)
  const task = async (role, phase) => {
    let result
    const count = phase === 'setup' ? 4 : phase === 'paused' ? 1 : 2
    for (let step = 0; step <= count; step++) {
      const reply = await model(role, phase, result)
      assert.equal(reply.status, 200, reply.text)
      const event = reply.text.split('\n').filter(line => line.startsWith('data: {')).map(line => JSON.parse(line.slice(6)))[0]
      const action = event.choices[0].delta.tool_calls?.[0].function
      if (step === count) assert.match(reply.text, / complete/u)
      else {
        assert.ok(action)
        if (phase !== 'setup') assert.equal(JSON.parse(action.arguments).tab_id, role === 'ALPHA' ? 41 : 73)
      }
      result = phase === 'setup' && step === 0 ? 'Navigated about:blank'
        : phase === 'paused' ? 'The user took over this Browser'
        : '/ownership/' + role.toLowerCase() + ' (Page content unchanged since the previous browser result.)'
    }
  }
  const receipt = (role, phase) => post('/ownership/receipt', {
    path: '/ownership/' + role.toLowerCase(), event: 'apply', value: role + ' ' + phase,
  })
  await task('ALPHA', 'setup')
  await task('BETA', 'setup')
  const bindings = { alpha: 41, beta: 73, alphaSession: 'session-alpha', betaSession: 'session-beta' }
  assert.equal((await post('/ownership/register', bindings)).status, 200)
  await receipt('ALPHA', 'setup')
  await receipt('BETA', 'setup')
  await task('ALPHA', 'background')
  await task('BETA', 'background')
  await receipt('ALPHA', 'background')
  await receipt('BETA', 'background')
  assert.equal((await model('ALPHA', 'pending')).status, 200)
  assert.equal((await model('ALPHA', 'pending', '/ownership/alpha ALPHA pending')).status, 200)
  const held = fetch(base + '/ownership/hold/alpha?source=/ownership/alpha')
  for (let count = 0; count < 20; count++) {
    if ((await (await fetch(base + '/ownership/hold-state')).json()).pending) break
    await new Promise(resolve => setTimeout(resolve, 5))
  }
  assert.equal((await post('/ownership/takeover-ack', { tab: 41 })).status, 200)
  await task('BETA', 'independent')
  await receipt('BETA', 'independent')
  assert.equal((await post('/ownership/release', {})).status, 200)
  assert.equal((await held).status, 200)
  assert.equal((await model('ALPHA', 'pending', 'Browser action cancelled')).status, 200)
  assert.equal((await model('ALPHA', 'pending', 'The user took over this Browser')).status, 200)
  await task('ALPHA', 'paused')
  await task('ALPHA', 'resumed')
  await receipt('ALPHA', 'resumed')
  assert.equal((await post('/ownership/verified', bindings)).status, 200)
  fixture.check()
})

test('a swapped source in a model result fails the fixture', async t => {
  const { model } = await start(t)
  assert.equal((await model('ALPHA', 'setup')).status, 200)
  assert.equal((await model('ALPHA', 'setup', '/ownership/beta')).status, 500)
})

test('takeover cannot be acknowledged after the native page handler has already returned', async t => {
  const { post } = await start(t)
  assert.equal((await post('/ownership/takeover-ack', { tab: 41 })).status, 500)
})
