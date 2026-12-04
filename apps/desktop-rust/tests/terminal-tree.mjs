// Run the actual native binary's keyless Windows Terminal scenario without a WebView.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { isAbsolute } from 'node:path'

const binary = process.env.HYDRA_DESKTOP_RUST_BIN
assert.ok(binary && isAbsolute(binary), 'Set HYDRA_DESKTOP_RUST_BIN to the built Windows executable')
const result = spawnSync(binary, ['--smoke-terminal-tree'], {
  env: { ...process.env, HYDRA_DESKTOP_NODE: process.execPath },
  encoding: 'utf8', timeout: 60_000, windowsHide: true,
})
assert.ifError(result.error)
assert.equal(result.status, 0, result.stderr)
assert.equal(result.stdout.replaceAll('\r\n', '\n'), readFileSync(new URL('./snapshots/terminal-tree.expected.txt', import.meta.url), 'utf8'))
console.log('Windows Terminal tree snapshot matched the headless native scenario')
