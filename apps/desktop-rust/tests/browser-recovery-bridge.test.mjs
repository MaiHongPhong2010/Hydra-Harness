import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_bridge.js', import.meta.url), 'utf8')

function deferred() {
  let resolve
  const promise = new Promise(done => { resolve = done })
  return { promise, resolve }
}

function install(invoke, recovery = true) {
  const events = []
  const calls = []
  const window = {
    dispatchEvent: event => events.push(event.type),
    __TAURI_INTERNALS__: { invoke(command, { request }) {
      assert.equal(command, 'native_browser')
      const value = JSON.parse(JSON.stringify(request))
      calls.push(value)
      return Promise.resolve(invoke(value))
    } },
  }
  runInNewContext(source, { window, browserSession: true, browserManagement: false, browserRecovery: recovery, Event })
  return { api: window.hydraBrowser, calls, events }
}

test('recovery is optional and uses dedicated requests bound natively to the current chat', async () => {
  const disabled = install(() => ({}), false)
  assert.equal(disabled.api.agentProfiles, undefined)
  assert.equal(disabled.api.selectAgentProfile, undefined)
  const profiles = { profiles: [{ id: 'saved-login', selected: false, claimed: false }], selected: null }
  const { api, calls } = install(() => profiles)
  await api.bindSession('chat-a')
  assert.equal(await api.agentProfiles(), profiles)
  assert.equal(await api.selectAgentProfile('saved-login'), profiles)
  assert.equal(await api.selectAgentProfile(null), profiles)
  assert.deepEqual(calls, [
    { kind: 'bindSession', session: 'chat-a' }, { kind: 'agentProfiles' },
    { kind: 'selectAgentProfile', profile: 'saved-login' }, { kind: 'selectAgentProfile', profile: null },
  ])
})

test('rebinding discards old inventory and prevents a queued selection from reaching another chat', async () => {
  const held = deferred()
  const started = deferred()
  let first = true
  const { api, calls, events } = install(request => {
    if (request.kind === 'agentProfiles' && first) {
      first = false
      started.resolve()
      return held.promise
    }
    return { profiles: [], selected: null }
  })
  await api.bindSession('chat-a')
  const reading = api.agentProfiles()
  await started.promise
  const selecting = api.selectAgentProfile('saved-login')
  const rebinding = api.bindSession('chat-b')
  const refusals = Promise.all([
    assert.rejects(reading, /current chat changed/),
    assert.rejects(selecting, /current chat changed/),
  ])
  held.resolve({ profiles: [], selected: 'old-login' })
  await refusals
  await rebinding
  await api.agentProfiles()
  assert.deepEqual(calls, [
    { kind: 'bindSession', session: 'chat-a' }, { kind: 'agentProfiles' },
    { kind: 'bindSession', session: 'chat-b' }, { kind: 'agentProfiles' },
  ])
  assert.deepEqual(events, ['hydra:browser-agent-session-changed', 'hydra:browser-agent-session-changed'])
})

test('an in-flight selection stays with its original binding and its stale reply cannot update the next chat', async () => {
  const held = deferred()
  const started = deferred()
  const owners = []
  let bound
  const { api } = install(request => {
    if (request.kind === 'bindSession') bound = request.session
    if (request.kind === 'selectAgentProfile') {
      owners.push(bound)
      started.resolve()
      return held.promise
    }
    return { profiles: [], selected: null }
  })
  await api.bindSession('chat-a')
  const selecting = api.selectAgentProfile('saved-login')
  await started.promise
  const rebinding = api.bindSession('chat-b')
  const refused = assert.rejects(selecting, /current chat changed/)
  held.resolve({ profiles: [], selected: 'saved-login' })
  await refused
  await rebinding
  assert.deepEqual(owners, ['chat-a'])
  assert.equal(bound, 'chat-b')
})
