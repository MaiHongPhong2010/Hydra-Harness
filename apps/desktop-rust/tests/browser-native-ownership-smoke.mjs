// Real Windows Host/stdio bridge, native dispatcher and WebView2 children; no visible windows.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { ownershipFixture } from './fixtures/browser-native-ownership-server.mjs'

assert.equal(process.platform, 'win32')
const home = mkdtempSync(join(tmpdir(), 'Hydra Hidden Browser Ownership '))
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = resolve(process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js'))
const fixture = ownershipFixture()
try {
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const result = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
    cwd: home, timeout: 120_000, windowsHide: true,
    env: {
      ...process.env, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
      TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1',
      DEEPSEEK_API_KEY: 'hydra-local-fixture', DEEPSEEK_BASE_URL: base,
      HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-ownership',
    },
  })
  process.stdout.write(result.stdout)
  process.stderr.write(result.stderr)
  assert.match(result.stdout, /hidden Browser pop-out built session-popout-\d+/u)
  assert.match(result.stdout, /hidden WebView2 Browser agent smoke passed/u)
  fixture.check()
  console.log('Real hidden WebView2 main/pop-out preserved two session tabs during user selection, pending takeover and returned control')
} catch (error) {
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  try { fixture.check() } catch (fixtureError) { console.error(fixtureError) }
  throw error
} finally {
  await fixture.close()
  rmSync(home, { recursive: true, force: true, maxRetries: 5 })
}
