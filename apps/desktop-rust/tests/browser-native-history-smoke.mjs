// Match Browser history effects to page receipts on two exact loopback origins.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdtempSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { promisify } from 'node:util'

assert.equal(process.platform, 'win32')
for (const key of ['HYDRA_TEST_CLI_ENTRY', 'HYDRA_DESKTOP_RUST_BIN']) {
  assert.ok(process.env[key] && isAbsolute(process.env[key]) && existsSync(process.env[key]), key)
}
const home = mkdtempSync(join(tmpdir(), 'Hydra Native History '))
const turns = new Map()
const visits = []
const counts = { first: 0, second: 0 }
let failure
let verified = false
let first
let second
const json = (response, data) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(data))
const handler = async (request, response) => {
  response.setHeader('Access-Control-Allow-Origin', '*')
  try {
    const origin = 'http://127.0.0.1:' + request.socket.localPort
    const url = new URL(request.url, origin)
    let raw = ''
    for await (const chunk of request) raw += chunk.toString()
    const body = raw ? JSON.parse(raw) : undefined
    if (request.method === 'GET' && url.pathname === '/history/config') { json(response, { first, second }); return }
    if (request.method === 'GET' && url.pathname === '/history/counts') { json(response, counts); return }
    if (request.method === 'GET' && ['/a', '/b', '/personal'].includes(url.pathname)) {
      if (url.pathname === '/personal') { response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Personal history fixture</title><p>Personal tab</p>'); return }
      if (url.pathname !== '/personal') counts[origin === first ? 'first' : 'second']++
      const title = url.pathname === '/a' ? 'History A' : 'History B'
      response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
        '<!doctype html><title>' + title + '</title><p id="state">' + title + '</p><button id="push">Push state</button><script>'
        + 'const record=event=>fetch(' + JSON.stringify(first + '/history/receipt') + ',{method:"POST",body:JSON.stringify({url:location.href,event})});'
        + 'const update=()=>{document.getElementById("state").textContent=location.hash?"History state":' + JSON.stringify(title) + ';void record("popstate")};'
        + 'addEventListener("pageshow",()=>void record("pageshow"));addEventListener("popstate",update);'
        + 'document.getElementById("push").onclick=e=>{if(!e.isTrusted)throw Error("Untrusted push");history.pushState({},"",location.pathname+"#state");update()};</script>')
      return
    }
    if (url.pathname === '/history/receipt') {
      assert.ok([first + '/a', second + '/b', second + '/b#state'].includes(body.url))
      assert.ok(['pageshow', 'popstate'].includes(body.event))
      visits.push(body)
      json(response, {})
      return
    }
    if (url.pathname === '/history/verified') {
      assert.ok(Number.isSafeInteger(body.tabId) && Number.isSafeInteger(body.personal) && body.tabId !== body.personal)
      assert.equal(body.url, first + '/a')
      verified = true
      json(response, {})
      return
    }
    if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
    const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
    const task = body.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content))
      .findLast(text => /HISTORY (setup|roundtrip|same-document|blocked|denied|approved|paused)/u.test(text))
    const phase = /HISTORY ([a-z-]+)/u.exec(task ?? '')?.[1]
    if (toolTurn) assert.ok(phase)
    const seq = turns.get(phase) ?? 0
    const wait = text => ['browser_wait_for', { text, time: 5 }]
    const plan = phase === 'setup' ? [['browser_navigate', { url: first + '/a' }], wait('History A'), ['browser_navigate', { url: second + '/b' }], wait('History B')]
      : phase === 'roundtrip' ? [['browser_back', {}], wait('History A'), ['browser_forward', {}], wait('History B'), ['browser_navigate_back', {}], ['browser_forward', {}]]
        : phase === 'same-document' ? [['browser_click', { target: '#push' }], wait('History state'), ['browser_back', {}], wait('History B'), ['browser_forward', {}], wait('History state'), ['browser_back', {}]]
          : [['browser_back', {}]]
    if (toolTurn && seq > 0) {
      const content = body.messages.findLast(message => message.role === 'tool')?.content
      assert.equal(typeof content, 'string')
      const result = content.split('\n\n', 1)[0]
      const previous = plan[seq - 1][0]
      if (phase === 'blocked') assert.match(result, /cannot be opened|blocked in Browser settings/u)
      else if (phase === 'denied') assert.match(result, /not approved/u)
      else if (phase === 'paused') assert.match(result, /took over/u)
      else {
        assert.doesNotMatch(result, /Action failed:|invalid output|operation is unavailable|Error:/u)
        if (previous === 'browser_navigate') assert.match(result, /^Navigated/u)
        if (previous === 'browser_back' || previous === 'browser_navigate_back') assert.match(result, /^Went back to /u)
        if (previous === 'browser_forward') assert.match(result, /^Went forward to /u)
      }
    }
    const action = toolTurn ? plan[seq] : undefined
    if (action) assert.ok(body.tools.some(tool => tool.function?.name === action[0]), action[0])
    if (toolTurn) turns.set(phase, seq + 1)
    response.writeHead(200, { 'content-type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'history-fixture', model: body.model,
      object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n')
    if (action) {
      send({ role: 'assistant', tool_calls: [{ index: 0, id: 'history-' + phase + '-' + seq, type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      send({ role: 'assistant', content: toolTurn ? 'History ' + phase + ' complete' : 'History fixture' }, null)
      send({}, 'stop')
    }
    response.end('data: [DONE]\n\n')
  } catch (error) {
    failure ??= error
    console.error('History fixture failed', error)
    response.writeHead(500).end(String(error))
  }
}
const servers = [createServer(handler), createServer(handler)]
try {
  for (const server of servers) { server.listen(0, '127.0.0.1'); await once(server, 'listening') }
  first = 'http://127.0.0.1:' + servers[0].address().port
  second = 'http://127.0.0.1:' + servers[1].address().port
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('HYDRA_')))
  const result = await promisify(execFile)(process.execPath, [process.env.HYDRA_TEST_CLI_ENTRY, 'desktop', '--smoke-browser-hidden'], {
    cwd: home, timeout: 150_000, windowsHide: true, env: { ...environment,
      HYDRA_DESKTOP_RUST_BIN: process.env.HYDRA_DESKTOP_RUST_BIN, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
      TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1', HYDRA_DESKTOP_BROWSER_FIXTURE: first + '/',
      HYDRA_DESKTOP_BROWSER_HISTORY_FIXTURE: second + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-history',
      DEEPSEEK_API_KEY: 'hydra-local-fixture', DEEPSEEK_BASE_URL: first,
    },
  })
  process.stdout.write(result.stdout)
  process.stderr.write(result.stderr)
  if (failure) throw failure
  assert.equal(verified, true)
  assert.deepEqual(Object.fromEntries(turns), { setup: 5, roundtrip: 7, 'same-document': 8, blocked: 2, denied: 2, approved: 2, paused: 2 })
  assert.ok(visits.filter(visit => visit.url === first + '/a').length >= 3)
  assert.ok(visits.some(visit => visit.url === second + '/b#state' && visit.event === 'popstate'))
  console.log('Native history verified Back, Forward, same-document entries, exact destination approvals, blocked targets and personal-tab preservation')
} catch (error) {
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  if (failure) throw failure
  throw error
} finally {
  for (const server of servers) { server.closeAllConnections(); await new Promise(resolve => server.close(resolve)) }
  assert.equal(dirname(resolve(home)), resolve(tmpdir()))
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
