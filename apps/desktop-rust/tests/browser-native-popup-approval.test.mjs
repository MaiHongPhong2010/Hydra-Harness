import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createRequire } from 'node:module'
import test from 'node:test'
import { observePopupApprovalLog, popupApproval, popupSessionActivity } from './fixtures/browser-native-popup-approval.mjs'

const require = createRequire(import.meta.url)
// The source-only runner reuses the installed test toolchain's WebSocket dependency.
const { WebSocket, WebSocketServer } = createRequire(require.resolve('vitest'))('ws')
const settings = (request, response) => {
  if (request.url !== '/api/settings.describe') return false
  assert.equal(request.headers.origin, 'http://127.0.0.1:' + request.headers.host.split(':').at(-1))
  response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify({ result: { ok: true, value: {
    namespaces: [{ ns: 'browser-electron', value: { controlEnabled: true, browserPermissions: { browsing: 'ask' } } }],
  } } }))
  return true
}
const mux = (server, frame) => {
  const sockets = new WebSocketServer({ server })
  sockets.on('connection', (socket, request) => {
    assert.equal(request.url, '/api/events.mux')
    assert.equal(request.headers.origin, 'http://127.0.0.1:' + server.address().port)
    socket.send(JSON.stringify(frame))
  })
  return sockets
}

for (const outcome of ['rejected', 'allowed-once']) test('Popup approval hold uses the existing API for ' + outcome, async () => {
  const approval = popupApproval(WebSocket)
  const url = 'http://127.0.0.1:5001/popup-explicit'
  const frame = { type: 'server-request', rpcId: 'owned-wait', payload: { type: 'approval/requested',
    sessionId: 'owned-session', approvalId: 'owned-approval', toolName: 'browser_open_tab',
    callId: 'agent-fixture-14', reason: 'Browser permissions: browsing. Action: browser_open_tab. ' + url } }
  let released = false, answered = false
  const server = createServer(async (request, response) => {
    if (settings(request, response)) return
      assert.equal(request.url, '/api/respond')
      assert.equal(request.method, 'POST')
      assert.equal(request.headers.origin, 'http://127.0.0.1:' + server.address().port)
      assert.deepEqual(JSON.parse((await Array.fromAsync(request)).join('')), {
        type: 'client-response', rpcId: 'owned-wait', result: { ok: true,
          value: { sessionId: 'owned-session', approvalId: 'owned-approval', outcome } },
      })
      answered = true
      response.writeHead(200, { 'content-type': 'application/json' }).end('{"accepted":true}')
  })
  const sockets = mux(server, frame)
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  try {
    const armed = approval.arm('agent-fixture-14', url, outcome)
    assert.equal(approval.stage('http://127.0.0.1:' + server.address().port, () => { released = true }), true)
    await armed
    assert.equal(released, false)
    await approval.observed()
    assert.equal(answered, true)
    assert.equal(released, true)
    assert.equal(approval.decisions[0].outcome, outcome)
    assert.equal(approval.stage('unused', () => {}), false)
  } finally {
    approval.close(); sockets.close(); server.closeAllConnections(); await new Promise(resolve => server.close(resolve))
  }
})

test('Popup approval refuses a different invocation before sending any answer', async () => {
  const approval = popupApproval(WebSocket)
  let answers = 0
  const server = createServer((request, response) => {
    if (settings(request, response)) return
    if (request.url === '/api/respond') answers++
    response.writeHead(200).end('{}')
  })
  const sockets = mux(server, {
      type: 'server-request', rpcId: 'wrong-wait', payload: { type: 'approval/requested',
        toolName: 'browser_open_tab', callId: 'other-invocation' },
  })
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  try {
    const armed = approval.arm('agent-fixture-14', 'http://127.0.0.1:5001/popup-explicit', 'allowed-once')
    let receive
    const failed = new Promise(resolve => { receive = resolve })
    approval.stage('http://127.0.0.1:' + server.address().port, error => { receive(error) })
    await armed.catch(error => { assert.match(String(error), /other-invocation/u) })
    assert.match(String(await failed), /other-invocation/u)
    assert.match(approval.diagnostics().failure, /other-invocation/u)
    await assert.rejects(approval.observed(), /other-invocation/u)
    assert.equal(answers, 0)
  } finally {
    approval.close(); sockets.close(); server.closeAllConnections(); await new Promise(resolve => server.close(resolve))
  }
})

test('Popup approval refuses noncanonical or nonloopback Host origins', async () => {
  for (const origin of ['https://127.0.0.1:5000', 'http://localhost:5000', 'http://127.0.0.1:5000/']) {
    const approval = popupApproval(WebSocket)
    const armed = approval.arm('agent-fixture-14', 'http://127.0.0.1:5001/popup-explicit', 'rejected')
    approval.stage(origin, () => {})
    await assert.rejects(Promise.all([armed, approval.observed()]))
    approval.close()
  }
})

for (const redirected of ['GET', 'POST']) test('Popup approval refuses a ' + redirected + ' redirect', async () => {
  const approval = popupApproval(WebSocket)
  let followed = 0
  const target = createServer((_request, response) => { followed++; response.writeHead(200).end('{}') })
  target.listen(0, '127.0.0.1'); await once(target, 'listening')
  const url = 'http://127.0.0.1:5001/popup-explicit'
  const server = createServer((request, response) => {
    if (settings(request, response)) return
    response.writeHead(307, { location: 'http://127.0.0.1:' + target.address().port }).end()
  })
  const sockets = redirected === 'POST' ? mux(server, {
      type: 'server-request', rpcId: 'owned-wait', payload: { type: 'approval/requested', toolName: 'browser_open_tab',
        callId: 'agent-fixture-14', sessionId: 'owned-session', approvalId: 'owned-approval',
        reason: 'Browser permissions: browsing. Action: browser_open_tab. ' + url },
  }) : undefined
  if (redirected === 'GET') server.on('upgrade', (_request, socket) => socket.end('HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:' + target.address().port + '\r\nConnection: close\r\nContent-Length: 0\r\n\r\n'))
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  try {
    const armed = approval.arm('agent-fixture-14', url, 'rejected')
    approval.stage('http://127.0.0.1:' + server.address().port, () => {})
    await assert.rejects(Promise.all([armed, approval.observed()]), /fetch failed|upgrade refused: 307/u)
    assert.equal(followed, 0)
  } finally {
    approval.close()
    sockets?.close()
    for (const owned of [server, target]) { owned.closeAllConnections(); await new Promise(resolve => owned.close(resolve)) }
  }
})

test('Popup approval replay requires both exact decisions and results in one durable log', () => {
  const directory = mkdtempSync(join(tmpdir(), 'Hydra popup approval log '))
  const sessions = join(directory, 'sessions')
  mkdirSync(sessions)
  const decisions = ['rejected', 'allowed-once'].map((outcome, index) => ({ sessionId: 'owned-session',
    approvalId: 'owned-approval-' + index, callId: 'agent-fixture-' + (14 + index * 2),
    url: 'http://127.0.0.1:5001/popup-explicit', outcome }))
  const results = new Map(decisions.map(decision => [decision.callId, {}]))
  const events = decisions.flatMap((decision, index) => [
    { type: 'approval/asked', seq: index * 3, data: { id: decision.approvalId, toolName: 'browser_open_tab',
      callId: decision.callId, reason: 'Browser permissions: browsing. Action: browser_open_tab. ' + decision.url } },
    { type: 'approval/decided', seq: index * 3 + 1, data: { id: decision.approvalId, outcome: decision.outcome } },
    { type: 'tool/result', seq: index * 3 + 2, data: { message: { source: { callId: decision.callId },
      content: [{ type: 'tool-result', isError: decision.outcome === 'rejected', content: [{ type: 'text', text: 'Synthetic fixture result' }] }] } } },
  ])
  const write = value => writeFileSync(join(sessions, 'owned.jsonl'), value.map(event => JSON.stringify(event)).join('\n') + '\n')
  try {
    write(events)
    assert.equal(popupSessionActivity(directory).filter(event => event.type === 'approval/asked').length, 2)
    assert.deepEqual(observePopupApprovalLog(directory, decisions, results), {
      explicitApprovalPairsReplayed: 2, approvalAndToolResultsSameSessionLog: true,
    })
    write(events.filter(event => event.type !== 'tool/result'))
    assert.throws(() => observePopupApprovalLog(directory, decisions, results))
    write(events.map(event => event.type === 'approval/decided' ? { ...event, data: { ...event.data, outcome: 'allowed-once' } } : event))
    assert.throws(() => observePopupApprovalLog(directory, decisions, results))
  } finally { rmSync(directory, { recursive: true, force: true }) }
})
