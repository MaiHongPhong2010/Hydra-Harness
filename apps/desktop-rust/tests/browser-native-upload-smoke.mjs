// Verify selected-file approvals and actual upload bytes through the Windows Agent Browser.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { uploadFixture } from './fixtures/browser-native-upload-server.mjs'

assert.equal(process.platform, 'win32')
const home = mkdtempSync(join(tmpdir(), 'Hydra Browser Upload '))
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js')
const path = join(home, 'approved fixture.txt')
const contents = Buffer.from('Approved native Browser upload bytes.\n')
writeFileSync(path, contents)
const stalePath = join(home, 'revoked fixture.txt')
writeFileSync(stalePath, 'The interrupted approval must not select this file.\n')
const fixture = uploadFixture({ path, stalePath, contents })
const { server } = fixture

try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const origin = 'http://127.0.0.1:' + server.address().port
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(HYDRA_|WEBVIEW2_|NODE_OPTIONS$)|KEY|TOKEN|PASSWORD|SECRET/iu.test(name)))
  const { stdout, stderr } = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
    cwd: home,
    windowsHide: true,
    env: { ...environment,
      ...(process.env.HYDRA_DESKTOP_RUST_BIN ? { HYDRA_DESKTOP_RUST_BIN: process.env.HYDRA_DESKTOP_RUST_BIN } : {}),
      HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'), HYDRA_TELEMETRY_DISABLED: '1',
      TEMP: home, TMP: home, TMPDIR: home,
      DEEPSEEK_API_KEY: 'native-upload-fixture', DEEPSEEK_BASE_URL: origin,
      HYDRA_DESKTOP_BROWSER_FIXTURE: origin + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'uploads',
    },
    timeout: 150_000,
  })
  process.stdout.write(stdout)
  process.stderr.write(stderr)
  assert.match(stdout, /hidden WebView2 Agent upload approval passed/)
  fixture.check()
  console.log('Windows Browser verified upload bytes, policy, stale documents, takeover revocation and fresh approval.')
} catch (error) {
  if (error.stderr) process.stderr.write(error.stderr)
  throw error
} finally {
  await fixture.close()
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
