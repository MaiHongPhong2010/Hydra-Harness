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
