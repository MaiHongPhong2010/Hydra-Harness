// Verify selected-file approvals and actual upload bytes through the Windows Agent Browser.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'

assert.equal(process.platform, 'win32')
const home = mkdtempSync(join(tmpdir(), 'Hydra Browser Upload '))
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js')
const path = join(home, 'approved fixture.txt')
const contents = Buffer.from('Approved native Browser upload bytes.\n')
writeFileSync(path, contents)
const stalePath = join(home, 'revoked fixture.txt')
writeFileSync(stalePath, 'The interrupted approval must not select this file.\n')
const selected = []
const calls = []
const received = []
let oldIndex
let currentIndex
let returnedIndex
let failure

const server = createServer(async (request, response) => {
  try {
    if (request.method === 'GET' && request.url.startsWith('/upload-fixture')) {
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
        '<!doctype html><title>Upload fixture</title>'
        + '<input id="file" type="file" hidden aria-label="Delivery document">'
        + '<button id="submit">Send upload</button><output id="receipt">Pending</output>'
        + '<script>const file=document.getElementById("file");'
        + 'file.addEventListener("change",()=>fetch("/selection",{method:"POST",body:file.files[0]?.name??""}));'
        + 'document.getElementById("submit").onclick=async()=>{'
        + 'const result=await fetch("/upload",{method:"POST",body:file.files[0]});'
        + 'document.getElementById("receipt").textContent=await result.text();}</script>',
      )
      return
    }
    if (request.method === 'POST' && request.url === '/selection') {
      const filename = Buffer.concat(await Array.fromAsync(request)).toString()
      selected.push(filename)
      assert.notEqual(filename, 'revoked fixture.txt', 'A revoked approval selected the old file')
      response.writeHead(204).end()
      return
    }
    if (request.method === 'POST' && request.url === '/upload') {
      const body = Buffer.concat(await Array.fromAsync(request))
      assert.deepEqual(body, contents)
      received.push(body)
      response.writeHead(200, { 'Content-Type': 'text/plain' }).end('Upload delivered')
      return
    }
    if (request.method !== 'POST' || !request.url.endsWith('/chat/completions')) {
      response.writeHead(404).end()
      return
    }
    const body = JSON.parse((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
    const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
    const seq = calls.length
    const result = JSON.stringify(body.messages?.findLast(message => message.role === 'tool'))
    const url = 'http://127.0.0.1:' + server.address().port + '/upload-fixture'
    if (toolTurn && [2, 11, 19].includes(seq)) {
      const match = /\[(\d+)\]<input> Delivery document/u.exec(result)
      assert.ok(match, result)
      if (seq === 2) oldIndex = Number(match[1])
      else if (seq === 11) currentIndex = Number(match[1])
      else returnedIndex = Number(match[1])
    }
    const actions = [
      ['browser_navigate', { url }],
      ['browser_snapshot', {}],
      ['browser_upload_file', { index: oldIndex, path }],
      ['browser_click', { target: '#submit' }],
      ['browser_wait_for', { text: 'Upload delivered', time: 6 }],
      ['browser_navigate', { url: url + '?new-document' }],
      ['browser_upload_file', { index: oldIndex, path }],
      undefined,
      ['browser_upload_file', { index: oldIndex, path }],
      undefined,
      ['browser_snapshot', {}],
      ['browser_upload_file', { index: currentIndex, path }],
      ['browser_click', { target: '#submit' }],
      ['browser_wait_for', { text: 'Upload delivered', time: 6 }],
      undefined,
      ['browser_upload_file', { index: currentIndex, path }],
      undefined,
      ['browser_navigate', { url: url + '?takeover' }],
      ['browser_snapshot', {}],
      ['browser_upload_file', { index: returnedIndex, path: stalePath }],
      undefined,
      ['browser_upload_file', { index: returnedIndex, path }],
      ['browser_click', { target: '#submit' }],
      ['browser_wait_for', { text: 'Upload delivered', time: 6 }],
      undefined,
    ]
    const action = toolTurn ? actions[seq] : undefined
    if (toolTurn) {
      if ([5, 14, 24].includes(seq)) assert.match(result, /Wait completed/)
      if (seq === 20) assert.match(result, /upload target or tab control changed/i)
      if (seq === 7) assert.match(result, /current file input|Observe the page again|upload document changed/i)
      if (seq === 9) assert.match(result, /uploads is blocked by Browser permissions/i)
      if (seq === 16) assert.match(result, /uploads was not approved|denied|reject/i)
      if (action) assert.ok(body.tools.some(tool => tool.function?.name === action[0]), action[0])
      calls.push(action?.[0] ?? 'done')
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
      id: 'native-upload', model: body.model, object: 'chat.completion.chunk', created: 0,
      choices: [{ index: 0, delta, finish_reason }],
    }) + '\n\n')
    if (action) {
      send({ role: 'assistant', tool_calls: [{ index: 0, id: 'upload-' + seq, type: 'function',
        function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      const text = seq === 9 ? 'Hydra upload blocked' : seq === 14 ? 'Hydra upload allowed'
        : seq === 16 ? 'Hydra upload rejected' : seq === 20 ? 'Hydra upload revoked'
          : seq === 24 ? 'Hydra upload resumed' : 'Hydra upload fixture finished'
      send({ role: 'assistant', content: toolTurn ? text : 'Upload fixture' }, null)
      send({}, 'stop')
    }
    response.end('data: [DONE]\n\n')
  } catch (error) {
    failure ??= error
    response.writeHead(500).end(String(error))
  }
})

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
  if (failure) throw failure
  assert.match(stdout, /hidden WebView2 Agent upload approval passed/)
  assert.equal(calls.length, 25)
  assert.equal(received.length, 3)
  assert.deepEqual(selected, Array(3).fill('approved fixture.txt'))
  console.log('Windows Browser verified upload bytes, policy, stale documents, takeover revocation and fresh approval.')
} catch (error) {
  if (error.stderr) process.stderr.write(error.stderr)
  if (failure) throw failure
  throw error
} finally {
  server.close()
  server.closeAllConnections()
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
