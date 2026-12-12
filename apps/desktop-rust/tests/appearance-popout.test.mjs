// Run the actual pop-out script with a controllable native theme and message delivery.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/appearance_smoke.js', import.meta.url), 'utf8')

async function exercise(nativeMatches) {
  const style = { colorScheme: 'dark' }
  const reports = []
  let channel
  let closed = false
  await runInNewContext(source + '(false, true)', {
    document: {
      documentElement: { style },
      body: { hasAttribute: name => name === 'data-ds-dark-theme' && style.colorScheme === 'dark' },
    },
    window: { __TAURI_INTERNALS__: { invoke: async () => nativeMatches && style.colorScheme === 'dark' } },
    BroadcastChannel: class {
      constructor() { channel = this }
      postMessage(data) {
        reports.push(data)
        // Lose the first report for each phase. Only a repeated observation gets acknowledged.
        if (typeof data === 'string' && reports.at(-2) === data) {
          this.onmessage({ data: 'ack-' + data })
          if (data === 'dark') style.colorScheme = 'light'
        }
      }
      close() { closed = true }
    },
    setTimeout(callback) {
      channel.onmessage({ data: 'probe' })
      callback()
    },
  })
  assert.ok(closed)
  return reports
}

test('pop-out repeats missed reports until the main window acknowledges each theme', async () => {
  assert.deepEqual(await exercise(true), ['ready', 'ready', 'dark', 'dark', 'light', 'light'])
})

test('a dark document alone cannot confirm the native dark theme', async () => {
  const reports = await exercise(false)
  assert.ok(!reports.includes('dark'))
  assert.match(reports.at(-1).error, /dark WebView and native window/)
})
