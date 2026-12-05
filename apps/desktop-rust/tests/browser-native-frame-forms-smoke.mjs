// Verify iframe form inputs and session replay through the built Windows Browser.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdtempSync, realpathSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { promisify } from 'node:util'
import { browserToolResultEvents } from './browser-native-drop-smoke.mjs'
import { frameFormsFixture, verifyProviderReplay } from './fixtures/browser-native-frame-forms.mjs'

assert.equal(process.platform, 'win32')
const cli = process.env.HYDRA_TEST_CLI_ENTRY
const native = process.env.HYDRA_DESKTOP_RUST_BIN
for (const path of [cli, native]) {
  assert.ok(path && isAbsolute(path) && existsSync(path), 'Set the built CLI and native executable paths')
}

const scratch = realpathSync(tmpdir())
const home = mkdtempSync(join(scratch, 'Hydra Frame Forms '))
const fixture = frameFormsFixture()
let proof
try {
  for (const server of [fixture.server, fixture.foreign]) {
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
  }
  const origin = 'http://127.0.0.1:' + fixture.server.address().port
  fixture.setForeignOrigin('http://127.0.0.1:' + fixture.foreign.address().port)
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(HYDRA_|WEBVIEW2_|NODE_OPTIONS$)|KEY|TOKEN|PASSWORD|SECRET/iu.test(name)))
  const result = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
    cwd: home, timeout: 240_000, windowsHide: true,
    env: { ...environment, HYDRA_DESKTOP_RUST_BIN: native, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
      TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1', HYDRA_DESKTOP_BROWSER_FIXTURE: origin + '/',
      HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-scroll', DEEPSEEK_API_KEY: 'hydra-frame-forms-fixture', DEEPSEEK_BASE_URL: origin },
  })
  process.stdout.write(result.stdout)
  process.stderr.write(result.stderr)
  assert.match(result.stdout, /hidden WebView2 Browser agent smoke passed/u)
  const pages = fixture.check()
  const replay = verifyProviderReplay(fixture.providerResults, fixture.expectedDurableResults, browserToolResultEvents(home))
  proof = { ...pages, ...replay }
} catch (error) {
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  console.error(JSON.stringify({ event: 'native-frame-forms-diagnostic', ...fixture.diagnostics() }))
  throw fixture.failure ?? error
} finally {
  try {
    await fixture.close()
  } finally {
    assert.equal(dirname(home), scratch)
    assert.equal(realpathSync(home), home)
    await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
  }
}
assert.equal(existsSync(home), false)
console.log(JSON.stringify({ event: 'native-frame-forms-accepted', ...proof, privateProfileRemoved: true }))
