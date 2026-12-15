import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/environment_bridge.js', import.meta.url), 'utf8')

test('the Settings bridge reads status and sends a single requested environment', async () => {
  const calls = []
  const window = {
    __TAURI_INTERNALS__: { async invoke(command, { request }) { calls.push({ command, ...request }) } },
  }
  runInNewContext(source, { window })
  await window.hydraDesktopEnvironment.status()
  await window.hydraDesktopEnvironment.select('wsl:Ubuntu tiếng Việt')
  assert.deepEqual(calls, [
    { command: 'desktop_environment', kind: 'status' },
    { command: 'desktop_environment', kind: 'select', value: 'wsl:Ubuntu tiếng Việt' },
  ])
})
