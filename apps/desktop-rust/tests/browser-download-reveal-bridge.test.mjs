import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_bridge.js', import.meta.url), 'utf8')

for (const enabled of [undefined, false, true]) {
  test(`download reveal follows the Windows download capability (${String(enabled)})`, async () => {
    const calls = []
    const window = { __TAURI_INTERNALS__: { invoke: async (command, payload) => {
      calls.push({ command, request: payload.request })
    } }, open: () => assert.fail('Download reveal must not open a browser'),
    dispatchEvent: () => assert.fail('Download reveal must not select a Browser tab') }
    runInNewContext(source, {
      window, browserManagement: false,
      ...(enabled === undefined ? {} : { browserDownloads: enabled }),
    })
    const api = window.hydraBrowser
    assert.equal(api.revealDownload, undefined)
    if (enabled !== true) {
      assert.equal(api.downloadManagement, undefined)
      return
    }
    assert.equal(Object.isFrozen(api.downloadManagement), true)
    await api.downloadManagement.revealDownload('completed-receipt')
    assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
      { command: 'native_browser', request: { kind: 'revealDownload', id: 'completed-receipt' } },
    ])
    await api.downloadManagement.openDownload('completed-receipt')
    assert.deepEqual(JSON.parse(JSON.stringify(calls[1])), {
      command: 'native_browser', request: { kind: 'openDownload', id: 'completed-receipt' },
    })
  })
}

test('download reveal propagates native refusal without opening another destination', async () => {
  const window = { __TAURI_INTERNALS__: { invoke: async () => { throw new Error('The downloaded file is unavailable') } } }
  runInNewContext(source, { window, browserManagement: false, browserDownloads: true })
  await assert.rejects(window.hydraBrowser.downloadManagement.revealDownload('removed-receipt'), /unavailable/u)
})
