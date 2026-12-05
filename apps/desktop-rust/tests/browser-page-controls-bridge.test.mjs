import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_bridge.js', import.meta.url), 'utf8')

for (const enabled of [undefined, false, true]) {
  test(`native page controls require an explicit runtime capability (${String(enabled)})`, async () => {
    const requests = []
    const window = { __TAURI_INTERNALS__: { invoke: async (_command, { request }) => { requests.push(request) } } }
    runInNewContext(source, {
      window, browserManagement: false,
      ...(enabled === undefined ? {} : { browserPageControls: enabled }),
    })
    assert.equal(window.hydraBrowser.pageControls, enabled === true ? true : undefined)
    assert.equal(window.hydraBrowser.bookmarks, undefined)
    if (enabled) {
      await window.hydraBrowser.request({ kind: 'find', tab: 7, query: 'needle' })
      await window.hydraBrowser.request({ kind: 'pageZoom', tab: 7, action: 'in' })
      assert.deepEqual(requests, [{ kind: 'find', tab: 7, query: 'needle' }, { kind: 'pageZoom', tab: 7, action: 'in' }])
    }
  })
}

for (const enabled of [undefined, false, true]) {
  test(`Browser keyboard ownership requires its Windows capability (${String(enabled)})`, () => {
    const window = {}
    runInNewContext(source, { window, browserManagement: false,
      ...(enabled === undefined ? {} : { browserKeyboardShortcuts: enabled }),
    })
    assert.equal(window.hydraBrowser.keyboardShortcuts, enabled === true ? true : undefined)
  })
}

test('takeover reaches Rust while a Browser state read is waiting for the same tab', async () => {
  const calls = []
  const state = { kind: 'state' }
  const takeover = { kind: 'agentPaused', tab: 7, paused: true }
  const returnControl = { kind: 'agentPaused', tab: 7, paused: false }
  let finishRead
  const read = new Promise(resolve => { finishRead = resolve })
  const window = { __TAURI_INTERNALS__: { invoke: async (_command, { request }) => {
    calls.push(request)
    if (request === state) return read
  } } }
  runInNewContext(source, { window, browserManagement: false, browserSession: true })
  const observing = window.hydraBrowser.request(state)
  await Promise.resolve()
  const takingControl = window.hydraBrowser.request(takeover)
  const returningControl = window.hydraBrowser.request(returnControl)
  try {
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual([...calls], [state, takeover])
  } finally {
    finishRead()
    await Promise.all([observing, takingControl, returningControl])
  }
  assert.deepEqual(calls, [state, takeover, returnControl])
})
