// Exercise WebView2's real OLE drop target in an isolated main window and chat pop-out.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

assert.equal(process.platform, 'win32', 'This fixture requires an interactive Windows desktop')
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const exe = process.env.HYDRA_TEST_DESKTOP_EXE
assert.ok(exe, 'Set HYDRA_TEST_DESKTOP_EXE to the built Rust desktop executable')
const require = createRequire(join(process.env.HYDRA_TEST_CLIENT_ROOT ?? cwd, 'apps/web/package.json'))
const { chromium } = require('playwright')
const root = mkdtempSync(join(tmpdir(), 'Hydra OLE drop '))
const image = join(root, 'dropped fixture.png')
const document = join(root, 'rejected document.txt')
const workspace = join(root, 'workspace')
mkdirSync(workspace)
mkdirSync(join(workspace, 'target'))
writeFileSync(join(workspace, 'move me.txt'), 'Windows internal move fixture\n')
writeFileSync(image, Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=', 'base64'))
writeFileSync(document, 'This document must not become an image attachment\n')
const listener = createServer()
listener.listen(0, '127.0.0.1')
await once(listener, 'listening')
const port = listener.address().port
await new Promise(resolve => listener.close(resolve))
const child = spawn(exe, ['--native'], {
  cwd: root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
  env: { ...process.env, HYDRA_HOME: join(root, 'home'), HYDRA_AGENTS_HOME: join(root, '.agents'),
    HYDRA_TELEMETRY_DISABLED: '1', HYDRA_DESKTOP_NODE: process.execPath,
    HYDRA_DESKTOP_CLI_ENTRY: process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js'),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + port,
  },
})
const exited = once(child, 'exit')
let output = ''
child.stdout.on('data', chunk => { output += chunk })
child.stderr.on('data', chunk => { output += chunk })
const until = async (description, probe) => {
  for (let i = 0; i < 200; i++) {
    assert.equal(child.exitCode, null, 'Desktop exited before ' + description + '\n' + output)
    const value = await probe()
    if (value) return value
    await delay(100)
  }
  throw new Error(description + ' timed out\n' + output)
}
const driver = async args => (await promisify(execFile)('powershell.exe', ['-NoProfile', '-STA', '-File',
  join(cwd, 'apps/desktop-rust/tests/windows-file-drop.ps1'), ...args], { windowsHide: true, timeout: 20_000 })).stdout.trim()
const windows = async () => JSON.parse(await driver(['-ProcessId', String(child.pid)]))
let browser
try {
  await until('WebView2 debugger', async () => {
    try { return (await fetch('http://127.0.0.1:' + port + '/json/version')).ok }
    catch { return false }
  })
  browser = await chromium.connectOverCDP('http://127.0.0.1:' + port)
  const context = browser.contexts()[0]
  const page = await until('main shell', () => context.pages().find(page => /^http:\/\/127\.0\.0\.1:\d+\//u.test(page.url())))
  const origin = new URL(page.url()).origin
  const rpc = async (method, payload) => {
    const response = await fetch(origin + '/api/' + method, { method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'native-drop-fixture', method, payload }),
    })
    const { result } = await response.json()
    assert.equal(result.ok, true, JSON.stringify(result))
    return result.value
  }
  const { workspace: registered } = await rpc('workspace.create', { path: workspace })
  const session = await rpc('session.create', { workspaceId: registered.workspaceId })
  const sessionUrl = origin + '/?session=' + session.sessionId
  await page.goto(sessionUrl)
  const ready = async page => {
    await page.waitForFunction(() => {
      const dialog = [...window.document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label') ?? window.document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : undefined
        if (action) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
        return false
      }
      return window.document.querySelector('textarea:not(:disabled)') !== null
    })
  }
  await ready(page)
  const mainHandles = await windows()
  assert.equal(mainHandles.length, 1, 'one main native window')
  const drop = async (page, handle, path) => {
    await page.bringToFront()
    const rect = await page.locator('textarea:not(:disabled)').first().boundingBox()
    assert.ok(rect)
    assert.equal(await driver(['-Window', handle, '-X', String(Math.round(rect.x + rect.width / 2)),
      '-Y', String(Math.round(rect.y + rect.height / 2)), '-Path', path]), 'Copy', 'native OLE copy effect')
  }
  await drop(page, mainHandles[0], image)
  await page.getByRole('button', { name: 'Remove image dropped fixture.png', exact: true }).waitFor()
  const bytes = await page.getByAltText('dropped fixture.png', { exact: true }).evaluate(async img =>
    [...new Uint8Array(await (await fetch(img.src)).arrayBuffer())])
  assert.deepEqual(Buffer.from(bytes), readFileSync(image), 'the draft contains the selected image bytes')
  await page.getByRole('button', { name: 'Remove image dropped fixture.png', exact: true }).click()
  await drop(page, mainHandles[0], document)
  await page.getByText('Only PNG, JPG, WebP, and GIF images are supported', { exact: true }).waitFor()
  assert.equal(await page.getByRole('group', { name: 'Pending images', exact: true }).count(), 0)
  await page.evaluate(() => window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'files' })))
  const source = page.locator('[aria-label="Workspace files"] button').filter({ hasText: /^move me\.txt$/u })
  const target = page.locator('[aria-label="Workspace files"] button').filter({ hasText: /^target$/u })
  await source.dragTo(target)
  await until('internal Files move', () => {
    try { return readFileSync(join(workspace, 'target', 'move me.txt'), 'utf8') === 'Windows internal move fixture\n' }
    catch { return false }
  })
  await page.evaluate(id => window.hydraOpenSessionWindow(id), session.sessionId)
  const popout = await until('session pop-out', () => context.pages().find(candidate => candidate !== page && candidate.url() === sessionUrl))
  await ready(popout)
  const popupHandle = (await windows()).filter(handle => !mainHandles.includes(handle))
  assert.equal(popupHandle.length, 1, 'one new native session window')
  await drop(popout, popupHandle[0], image)
  await popout.getByRole('button', { name: 'Remove image dropped fixture.png', exact: true }).waitFor()
  assert.equal(await page.getByRole('button', { name: 'Remove image dropped fixture.png', exact: true }).count(), 0,
    'the drop belongs to the receiving window draft')
  const transcript = { image: 'dropped fixture.png', bytes: bytes.length, documentRejected: true,
    filesMove: 'target/move me.txt', popoutImage: true, separateWindowDraft: true }
  assert.deepEqual(transcript, JSON.parse(readFileSync(new URL('snapshots/windows-file-drop.expected.json', import.meta.url))))
  console.log(JSON.stringify(transcript))
} finally {
  await browser?.close()
  child.kill()
  await exited
  rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 })
}
