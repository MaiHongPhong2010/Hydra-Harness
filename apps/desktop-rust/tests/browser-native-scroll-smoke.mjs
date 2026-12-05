// Run the packaged Browser tools in hidden WebView2 and compare independent page offsets.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdtempSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { promisify } from 'node:util'
import { nativeScrollFixture } from './fixtures/browser-native-scroll-server.mjs'

assert.equal(process.platform, 'win32')
for (const key of ['HYDRA_TEST_CLI_ENTRY', 'HYDRA_DESKTOP_RUST_BIN']) {
  assert.ok(process.env[key] && isAbsolute(process.env[key]) && existsSync(process.env[key]), key)
}
const negative = process.argv.includes('--negative-control')
const home = mkdtempSync(join(tmpdir(), 'Hydra Scroll '))
const fixture = nativeScrollFixture({ negative })
try {
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('HYDRA_')))
  let result
  try {
    result = await promisify(execFile)(process.execPath, [process.env.HYDRA_TEST_CLI_ENTRY, 'desktop', '--smoke-browser-hidden'], {
      cwd: home, timeout: 240_000, windowsHide: true, env: { ...environment,
        HYDRA_DESKTOP_RUST_BIN: process.env.HYDRA_DESKTOP_RUST_BIN, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
        TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1', HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/',
        HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: negative ? 'agent' : 'agent-scroll', DEEPSEEK_API_KEY: 'hydra-local-fixture', DEEPSEEK_BASE_URL: base,
      },
    })
  } catch (error) {
    if (!negative) throw error
    assert.notEqual(error.code, 0)
    assert.notEqual(error.killed, true)
    const proof = fixture.checkNegative()
    console.log('Native negative control confirmed Scrolled while assigned pane and viewport stayed at zero')
    console.log(JSON.stringify(proof))
    result = undefined
  }
  if (result) {
    assert.equal(negative, false, 'The old native scroll negative control must reproduce the failure')
    process.stdout.write(result.stdout)
    process.stderr.write(result.stderr)
    fixture.check()
    console.log('Native nested scroll goldens passed for indexed ancestors, focused panes, viewport priority, edges, RTL, stale refs and takeover')
  }
} catch (error) {
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  throw error
} finally {
  await fixture.close()
  assert.equal(dirname(resolve(home)), resolve(tmpdir()))
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
