// Real WebView2 inventory and native queued-shortcut guards; physical accelerator ingestion is unverified.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

assert.equal(process.platform, 'win32')
const home = mkdtempSync(join(tmpdir(), 'Hydra Hidden Shortcut Guards '))
const cli = resolve(process.env.HYDRA_TEST_CLI_ENTRY ?? fileURLToPath(new URL('../../cli/lib/bin.js', import.meta.url)))
const receipts = []
let modelRequests = 0
const server = createServer(async (request, response) => {
  response.setHeader('Access-Control-Allow-Origin', '*')
  const path = new URL(request.url, 'http://127.0.0.1').pathname
  if (request.method === 'GET' && ['/shortcut-first', '/shortcut-second'].includes(path)) {
    response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end('<!doctype html><title>' + path.slice(1) + '</title><input aria-label="Page field">')
    return
  }
  if (request.method === 'POST' && path === '/shortcut-guard-receipt') {
    let body = ''
    for await (const chunk of request) body += chunk.toString()
    receipts.push(JSON.parse(body))
    response.writeHead(204).end()
    return
  }
  if (path.endsWith('/chat/completions')) modelRequests++
  response.writeHead(404).end()
})
try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const base = 'http://127.0.0.1:' + server.address().port
  const result = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
    cwd: home, timeout: 90_000, windowsHide: true,
    env: { ...process.env, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'), TEMP: home, TMP: home, TMPDIR: home,
      HYDRA_TELEMETRY_DISABLED: '1', DEEPSEEK_API_KEY: 'hydra-local-fixture', DEEPSEEK_BASE_URL: base,
      HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'shortcut-guards' },
  })
  process.stdout.write(result.stdout)
  process.stderr.write(result.stderr)
  assert.match(result.stdout, /hidden WebView2 queued Browser shortcut guards passed/u)
  assert.deepEqual(receipts, ['selected-tab', 'document', 'session-binding', 'shell-view', 'closed-tab']
    .map(name => ({ name, rejected: true, physicalInput: false })))
  assert.equal(modelRequests, 0)
  console.log('Native queued shortcuts rejected changed tab, document, binding, shell view and closed source; OS accelerator/focus ingestion not tested')
} catch (error) {
  console.error('Native shortcut guard receipts:', JSON.stringify(receipts))
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  throw error
} finally {
  server.close()
  server.closeAllConnections()
  // WebView2 can still write its profile after the native shell exits.
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
