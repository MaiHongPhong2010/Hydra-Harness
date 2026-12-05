// Run exact console goldens through a packaged Host and the hidden native WebView2 fixture.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdtempSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { promisify } from 'node:util'
import { nativeConsoleFixture } from './fixtures/browser-native-console-server.mjs'

assert.equal(process.platform, 'win32')
for (const name of ['HYDRA_TEST_CLI_ENTRY', 'HYDRA_DESKTOP_RUST_BIN']) {
  assert.ok(process.env[name] && isAbsolute(process.env[name]) && existsSync(process.env[name]), name + ' must name an explicit artifact')
}
const home = mkdtempSync(join(tmpdir(), 'Hydra Native Console '))
const fixture = nativeConsoleFixture()
try {
  fixture.server.listen(0, '127.0.0.1')
  await once(fixture.server, 'listening')
  const base = 'http://127.0.0.1:' + fixture.server.address().port
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('HYDRA_')))
  const result = await promisify(execFile)(process.execPath, [process.env.HYDRA_TEST_CLI_ENTRY, 'desktop', '--smoke-browser-hidden'], {
    cwd:home,timeout:150_000,windowsHide:true,
    env:{...environment,HYDRA_DESKTOP_RUST_BIN:process.env.HYDRA_DESKTOP_RUST_BIN,
      HYDRA_HOME:home,HYDRA_AGENTS_HOME:join(home,'.agents'),TEMP:home,TMP:home,TMPDIR:home,HYDRA_TELEMETRY_DISABLED:'1',
      HYDRA_DESKTOP_BROWSER_FIXTURE:base+'/',HYDRA_DESKTOP_BROWSER_COOKIE_PHASE:'agent',
      DEEPSEEK_API_KEY:'hydra-local-fixture',DEEPSEEK_BASE_URL:base},
  })
  process.stdout.write(result.stdout); process.stderr.write(result.stderr)
  assert.match(result.stdout,/hidden WebView2 Browser agent smoke passed/u)
  fixture.check()
  console.log('Native console goldens passed: severity, two pinned tabs, child-frame exclusion, document reset and no snapshot.')
} catch(error) {
  if(error.stdout) process.stdout.write(error.stdout)
  if(error.stderr) process.stderr.write(error.stderr)
  try { fixture.check() } catch(failure) { console.error(failure) }
  throw error
} finally {
  await fixture.close()
  assert.equal(dirname(resolve(home)),resolve(tmpdir()))
  await rm(home,{recursive:true,force:true,maxRetries:20,retryDelay:200})
}
