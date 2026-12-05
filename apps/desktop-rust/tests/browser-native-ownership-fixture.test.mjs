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
      model: 'loopback', tools: ['browser_navigate', 'browser_wait_for', 'browser_type', 'browser_click', 'browser_open_tab', 'browser_switch_tab', 'browser_close_tab', 'browser_snapshot', 'browser_hover', 'browser_press', 'browser_drag']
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
    const count = phase === 'opened' ? 9 : phase === 'setup' || phase === 'following' ? 4
      : phase === 'selected' ? 6 : phase === 'paused' ? 1 : phase === 'background' && role === 'ALPHA' ? 3 : 2
    for (let step = 0; step <= count; step++) {
      const reply = await model(role, phase, result)
      assert.equal(reply.status, 200, reply.text)
      const event = reply.text.split('\n').filter(line => line.startsWith('data: {')).map(line => JSON.parse(line.slice(6)))[0]
      const action = event.choices[0].delta.tool_calls?.[0].function
      if (step === count) assert.match(reply.text, / complete/u)
      else {
        assert.ok(action)
        const args = JSON.parse(action.arguments)
        if (action.name === 'browser_switch_tab') assert.equal(args.tab_id, phase === 'selected' ? 42 : 41)
        else if (action.name === 'browser_close_tab') assert.equal(args.tab_id, phase === 'selected' ? 43 : 42)
        else if (action.name === 'browser_drag') assert.deepEqual(args, { start_index: 187, end_index: 188 })
        else if (['opened', 'spare', 'selected', 'following'].includes(phase)) assert.equal(args.tab_id, undefined)
        else if (phase !== 'setup') assert.equal(args.tab_id, role === 'ALPHA' ? 41 : 73)
      }
      const source = ['opened', 'selected'].includes(phase) ? 'alpha-extra' : phase === 'spare' ? 'alpha-spare' : role.toLowerCase()
      result = ['setup', 'opened', 'spare'].includes(phase) && step === 0 ? 'Navigated or Opened a tab about:blank'
        : phase === 'paused' ? 'The user took over this Browser'
        : phase === 'opened' && action?.name === 'browser_snapshot' ? '/ownership/alpha-extra\n[187]<button> Drag start\n[188]<button> Drag end'
        : '/ownership/' + source + ' (Page content unchanged since the previous browser result.)'
    }
  }
  const receipt = (role, phase, source = role.toLowerCase()) => post('/ownership/receipt', {
    path: '/ownership/' + source, event: 'apply', value: role + ' ' + phase, trusted: true,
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
  await task('ALPHA', 'opened')
  await receipt('ALPHA', 'opened', 'alpha-extra')
  assert.equal((await post('/ownership/receipt', {
    path: '/ownership/alpha-extra', event: 'editor', value: 'ALPHA rich draft', trusted: true,
  })).status, 200)
  for (const event of ['hover', 'key', 'drag']) {
    assert.equal((await post('/ownership/receipt', { path: '/ownership/alpha-extra', event, value: 'ALPHA opened', trusted: true })).status, 200)
  }
  assert.equal((await post('/ownership/register-tabs', { alphaExtra: 42 })).status, 200)
  await task('ALPHA', 'spare')
  assert.equal((await post('/ownership/register-tabs', { alphaSpare: 43 })).status, 200)
  await task('ALPHA', 'selected')
  await receipt('ALPHA', 'switched', 'alpha-extra')
  await receipt('ALPHA', 'retained', 'alpha-extra')
  await task('ALPHA', 'following')
  await receipt('ALPHA', 'following')
  assert.equal((await post('/ownership/foreground-verified', {
    initialReveal: true, personalPreserved: true, followedAgent: true, notifications: true,
  })).status, 200)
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
