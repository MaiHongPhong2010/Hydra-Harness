// Local sidecar protocol checks; these do not launch WSL, a Host, or WebView2.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { mkdtempSync, rmSync, readdirSync, mkdirSync, writeFileSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

async function start(t, suite = 'ownership', home, mounted = false) {
  const nonce = randomBytes(32).toString('hex')
  const sourceDirectory = mounted ? join(home, 'mounted upload source') : undefined
  if (sourceDirectory) {
    mkdirSync(sourceDirectory)
    writeFileSync(join(sourceDirectory, '.hydra-upload-owner'), nonce)
  }
  const arguments_ = [fileURLToPath(new URL('./fixtures/browser-wsl-ownership-server.mjs', import.meta.url)), nonce, suite]
  if (sourceDirectory) arguments_.push(sourceDirectory)
  const child = spawn(process.execPath, arguments_,
    { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'],
      env: home ? { ...process.env, TMPDIR: home, TEMP: home, TMP: home } : process.env })
  const output = []
  let errors = ''
  child.stderr.setEncoding('utf8').on('data', text => { errors += text })
  const input = createInterface({ input: child.stdout })
  const ready = new Promise((resolve, reject) => {
    input.on('line', line => { const value = JSON.parse(line); output.push(value); if (value.event === 'fixture-ready') resolve(value) })
    child.once('error', reject)
  })
  const exited = once(child, 'close')
  t.after(async () => { child.stdin.end(); if (child.exitCode === null) child.kill(); await exited; input.close() })
  const value = await Promise.race([ready, exited.then(() => { throw new Error(errors || 'Sidecar exited before readiness') })])
  return { child, value, nonce, output, exited, sourceDirectory }
}

test('sidecar proves its exact nonce and IPv4 listener, and stops on stdin EOF', async t => {
  const { child, value, nonce, output, exited } = await start(t)
  assert.equal(value.nonce, nonce)
  assert.equal(value.bind, '127.0.0.1')
  assert.equal(value.platform, process.platform)
  const response = await fetch(value.health)
  assert.deepEqual(await response.json(), { nonce, fixture: value.fixture, platform: process.platform, bind: '127.0.0.1' })
  assert.equal((await fetch(value.health + '-wrong')).status, 404)
  assert.deepEqual(await (await fetch(value.fixture + '/ownership/hold-state')).json(), { pending: false })
  child.stdin.end()
  assert.deepEqual(await exited, [0, null])
  assert.ok(output.some(item => item.event === 'fixture-stopped' && item.verified === false))
  await assert.rejects(fetch(value.health, { signal: AbortSignal.timeout(1000) }))
})

test('sidecar withholds verified evidence when the Browser never completed its receipts', async t => {
  const { child, output, exited } = await start(t)
  child.stdin.write(JSON.stringify({ command: 'verify' }) + '\n')
  assert.deepEqual(await exited, [1, null])
  assert.ok(output.some(item => item.event === 'fixture-error'))
  assert.ok(output.every(item => item.event !== 'fixture-verified'))
  assert.ok(output.some(item => item.event === 'fixture-stopped' && item.verified === false))
})


test('upload sidecar requires completed byte receipts and removes its private source files', async t => {
  const home = mkdtempSync(join(tmpdir(), 'hydra-upload-sidecar-test '))
  t.after(() => rmSync(home, { recursive: true }))
  const { child, value, output, exited } = await start(t, 'upload', home)
  assert.equal(value.suite, 'upload')
  const manifest = await (await fetch(value.fixture + '/upload-manifest')).json()
  assert.equal(manifest.path.endsWith('approved fixture.txt'), true)
  assert.equal(readdirSync(home).length, 1)
  child.stdin.write(JSON.stringify({ command: 'verify' }) + '\n')
  assert.deepEqual(await exited, [1, null])
  assert.ok(output.some(item => item.event === 'fixture-error'))
  assert.ok(output.every(item => item.event !== 'fixture-verified'))
  assert.ok(output.some(item => item.event === 'fixture-stopped' && item.uploadFilesRemoved === true))
  assert.deepEqual(readdirSync(home), [])
})


test('an explicitly owned source parent stays separate from the rootfs sidecar temp directory', async t => {
  const home = mkdtempSync(join(tmpdir(), 'hydra-mounted-sidecar-test '))
  t.after(() => rmSync(home, { recursive: true }))
  const { child, value, nonce, output, exited, sourceDirectory } = await start(t, 'upload', home, true)
  const sentinel = join(home, 'keep.txt')
  writeFileSync(sentinel, 'keep')
  assert.equal(value.uploadSourceDirectory, sourceDirectory)
  const manifest = await (await fetch(value.fixture + '/upload-manifest')).json()
  assert.ok(manifest.path.startsWith(sourceDirectory))
  child.stdin.end()
  assert.deepEqual(await exited, [0, null])
  assert.ok(output.some(item => item.event === 'fixture-stopped' && item.uploadFilesRemoved === true))
  assert.deepEqual(readdirSync(sourceDirectory), ['.hydra-upload-owner'])
  assert.equal(readFileSync(join(sourceDirectory, '.hydra-upload-owner'), 'ascii'), nonce)
  assert.equal(readFileSync(sentinel, 'utf8'), 'keep')
})

test('a source parent without the exact nonce marker receives no upload files', async t => {
  const home = mkdtempSync(join(tmpdir(), 'hydra-unowned-source-test '))
  t.after(() => rmSync(home, { recursive: true }))
  const child = spawn(process.execPath, [fileURLToPath(new URL('./fixtures/browser-wsl-ownership-server.mjs', import.meta.url)),
    randomBytes(32).toString('hex'), 'upload', home], { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
  child.stdout.resume(); child.stderr.resume()
  assert.deepEqual(await once(child, 'close'), [1, null])
  assert.deepEqual(readdirSync(home), [])
})
