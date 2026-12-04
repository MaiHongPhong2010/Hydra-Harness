import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_bridge.js', import.meta.url), 'utf8')

for (const enabled of [undefined, false, true]) {
  test(`bookmarks are exposed independently of profile managers (${String(enabled)})`, async () => {
    const calls = []
    const window = { __TAURI_INTERNALS__: { invoke: async (command, payload) => {
      calls.push({ command, request: payload.request })
      return payload.request.kind === 'bookmarks' ? [{ id: 'saved' }] : null
    } } }
    runInNewContext(source, {
      window, browserManagement: false,
      ...(enabled === undefined ? {} : { browserBookmarks: enabled }),
    })
    const api = window.hydraBrowser
    assert.equal(api.basicNavigation, true)
    assert.equal(api.visits, undefined)
    assert.equal(api.pickDownloadDirectory, undefined)
    if (enabled !== true) {
      assert.equal(api.bookmarks, undefined)
      assert.equal(api.removeBookmark, undefined)
      return
    }
    assert.deepEqual(await api.bookmarks(), [{ id: 'saved' }])
    await api.removeBookmark('saved')
    assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
      { command: 'native_browser', request: { kind: 'bookmarks' } },
      { command: 'native_browser', request: { kind: 'removeBookmark', id: 'saved' } },
    ])
  })
}
