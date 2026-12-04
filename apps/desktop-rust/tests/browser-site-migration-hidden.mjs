// Verify Site migration through the real hidden WebView2 and native Browser bridge.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { promisify } from 'node:util'

assert.equal(process.platform, 'win32')
for (const name of ['HYDRA_TEST_CLI_ENTRY', 'HYDRA_DESKTOP_RUST_BIN', 'HYDRA_TEST_TMPDIR']) {
  assert.ok(process.env[name] && isAbsolute(process.env[name]), name + ' must name an absolute fixture path')
}
const cli = process.env.HYDRA_TEST_CLI_ENTRY
const native = process.env.HYDRA_DESKTOP_RUST_BIN
assert.ok(existsSync(cli) && existsSync(native))
const temporary = resolve(process.env.HYDRA_TEST_TMPDIR)
mkdirSync(temporary, { recursive: true })
const home = mkdtempSync(join(temporary, 'Hydra Site Migration Hidden '))
const electron = join(home, 'desktop-electron')
mkdirSync(electron)
const source = join(electron, 'browser-management.json')
const stages = {
  import: ['import-blocked', 'edited-allowed'],
  edit: ['edited-persisted', 'reblocked', 'removed-allowed'],
  removed: ['removal-persisted'],
}
const blocked = new Set(['import-blocked', 'reblocked'])
const requested = new Map()
let stage
let checks
let failure
let original
const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
const server = createServer(async (request, response) => {
  try {
    const origin = 'http://127.0.0.1:' + server.address().port
    const url = new URL(request.url, origin)
    if (request.headers.origin) {
      assert.match(request.headers.origin, /^http:\/\/127\.0\.0\.1:\d+$/u)
      response.setHeader('Access-Control-Allow-Origin', request.headers.origin)
      response.setHeader('Access-Control-Allow-Headers', 'content-type')
      response.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS')
    }
    if (request.method === 'OPTIONS') { response.writeHead(204).end(); return }
    if (request.method === 'GET' && url.pathname === '/fixture/config') { json(response, { stage, origin }); return }
    if (request.method === 'GET' && url.pathname === '/site-page') {
      const name = url.searchParams.get('case')
      assert.ok(stages[stage].includes(name), 'A request escaped its launch stage')
      requested.set(name, (requested.get(name) ?? 0) + 1)
      assert.ok(!blocked.has(name), 'A legacy or native Block reached the website: ' + name)
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' })
        .end('<!doctype html><title>Site migration ' + name + '</title><p>Synthetic WebView2 page</p>')
      return
    }
    if (request.method === 'POST' && url.pathname === '/fixture/check') {
      const body = JSON.parse(Buffer.concat(await Array.fromAsync(request)).toString())
      assert.equal(body.stage, stage)
      if (body.name === 'complete') assert.deepEqual([...checks], stages[stage])
      else {
        assert.equal(body.name, stages[stage][checks.size])
        assert.equal(requested.get(body.name) ?? 0, blocked.has(body.name) ? 0 : 1)
      }
      checks.add(body.name)
      json(response, {})
      return
    }
    response.writeHead(404).end()
  } catch (error) {
    failure ??= error
    if (!response.headersSent) response.writeHead(500)
    response.end(String(error))
  }
})

try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const origin = 'http://127.0.0.1:' + server.address().port
  original = Buffer.from(JSON.stringify({ history: [], downloads: [], bookmarks: [],
    sites: { [origin]: { access: 'block', media: 'block' } } }) + '\n')
  writeFileSync(source, original)
  const environment = Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !name.startsWith('HYDRA_') && !/KEY|TOKEN|SECRET|PASSWORD/iu.test(name)))
  for (stage of Object.keys(stages)) {
    checks = new Set()
    const { stdout, stderr } = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
      cwd: home, windowsHide: true, timeout: 90_000,
      env: { ...environment, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
        TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1',
        HYDRA_DESKTOP_RUST_BIN: native, HYDRA_DESKTOP_BROWSER_FIXTURE: origin + '/',
        HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'site-migration' },
    })
    process.stdout.write(stdout)
    process.stderr.write(stderr)
    if (failure) throw failure
    assert.match(stdout, /hidden WebView2 Site settings migration passed/u)
    assert.deepEqual([...checks], [...stages[stage], 'complete'])
    assert.deepEqual(readFileSync(source), original, 'The Electron source changed')
    const ledger = JSON.parse(readFileSync(join(home, 'browser-fixture', 'site-permissions.json'), 'utf8'))
    assert.equal(ledger.electronImported, true)
    assert.equal(ledger.sites.length, stage === 'import' ? 1 : 0)
    if (stage === 'import') assert.equal(ledger.sites[0].access, 'allow')
    assert.ok(!existsSync(join(home, 'desktop-rust', 'browser')), 'The fixture used a normal Browser profile')
  }
  assert.deepEqual([...requested], [['edited-allowed', 1], ['edited-persisted', 1], ['removed-allowed', 1], ['removal-persisted', 1]])
  console.log('Hidden WebView2 preserved Electron Block, native edits and removals across three launches.')
} catch (error) {
  if (error.stderr) process.stderr.write(error.stderr)
  if (failure) throw failure
  throw error
} finally {
  server.close()
  server.closeAllConnections()
  assert.equal(dirname(resolve(home)), temporary)
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
