import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_bridge.js', import.meta.url), 'utf8')

for (const enabled of [undefined, false, true]) {
  test(`the trusted Browser bridge advertises Agent uploads only when enabled (${String(enabled)})`, () => {
    const window = { __TAURI_INTERNALS__: { invoke: () => Promise.resolve() } }
    runInNewContext(source, {
      window, browserManagement: false, browserSession: true,
      ...(enabled === undefined ? {} : { browserAgentUploads: enabled }),
    })
    assert.equal(window.hydraBrowser.agentUploads, enabled === true ? true : undefined)
    assert.equal(Object.isFrozen(window.hydraBrowser), true)
    assert.equal(typeof window.hydraBrowser.bindSession, 'function')
    assert.equal(window.hydraBrowser.uploadFile, undefined)
  })
}
