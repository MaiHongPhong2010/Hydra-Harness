import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { observePopupApprovalLog, popupApproval } from './fixtures/browser-native-popup-approval.mjs'

for (const outcome of ['rejected', 'allowed-once']) test('Popup approval hold uses the existing API for ' + outcome, async () => {
  const approval = popupApproval()
  const url = 'http://127.0.0.1:5001/popup-explicit'
  const frame = { type: 'server-request', rpcId: 'owned-wait', payload: { type: 'approval/requested',
    sessionId: 'owned-session', approvalId: 'owned-approval', toolName: 'browser_open_tab',
    callId: 'agent-fixture-14', reason: 'Browser permissions: browsing. Action: browser_open_tab. ' + url } }
  let released = false, answered = false
  const server = createServer(async (request, response) => {
    if (request.url === '/api/events.mux') {
      assert.equal(request.method, 'GET')
      response.writeHead(200, { 'content-type': 'text/event-stream' }).end('data: ' + JSON.stringify(frame) + '\n\n')
    } else {
      assert.equal(request.url, '/api/respond')
      assert.equal(request.method, 'POST')
      assert.deepEqual(JSON.parse((await Array.fromAsync(request)).join('')), {
        type: 'client-response', rpcId: 'owned-wait', result: { ok: true,
          value: { sessionId: 'owned-session', approvalId: 'owned-approval', outcome } },
      })
      answered = true
      response.writeHead(200, { 'content-type': 'application/json' }).end('{"accepted":true}')
    }
  })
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
    approval.close(); server.closeAllConnections(); await new Promise(resolve => server.close(resolve))
  }
})

test('Popup approval refuses a different invocation before sending any answer', async () => {
  const approval = popupApproval()
  let answers = 0
  const server = createServer((request, response) => {
    if (request.url === '/api/respond') answers++
    response.writeHead(200, { 'content-type': 'text/event-stream' }).end('data: ' + JSON.stringify({
      type: 'server-request', rpcId: 'wrong-wait', payload: { type: 'approval/requested',
        toolName: 'browser_open_tab', callId: 'other-invocation' },
    }) + '\n\n')
  })
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  try {
    const armed = approval.arm('agent-fixture-14', 'http://127.0.0.1:5001/popup-explicit', 'allowed-once')
    let receive
    const failed = new Promise(resolve => { receive = resolve })
    approval.stage('http://127.0.0.1:' + server.address().port, error => { receive(error) })
    await armed
    assert.match(String(await failed), /other-invocation/u)
    assert.match(approval.diagnostics().failure, /other-invocation/u)
    await assert.rejects(approval.observed(), /other-invocation/u)
    assert.equal(answers, 0)
  } finally {
    approval.close(); server.closeAllConnections(); await new Promise(resolve => server.close(resolve))
  }
})

test('Popup approval refuses noncanonical or nonloopback Host origins', async () => {
  for (const origin of ['https://127.0.0.1:5000', 'http://localhost:5000', 'http://127.0.0.1:5000/']) {
    const approval = popupApproval()
    const armed = approval.arm('agent-fixture-14', 'http://127.0.0.1:5001/popup-explicit', 'rejected')
    approval.stage(origin, () => {})
    await armed
    await assert.rejects(approval.observed())
    approval.close()
  }
})

for (const redirected of ['GET', 'POST']) test('Popup approval refuses a ' + redirected + ' redirect', async () => {
  const approval = popupApproval()
  let followed = 0
  const target = createServer((_request, response) => { followed++; response.writeHead(200).end('{}') })
  target.listen(0, '127.0.0.1'); await once(target, 'listening')
  const url = 'http://127.0.0.1:5001/popup-explicit'
  const server = createServer((request, response) => {
    if (request.method === redirected) response.writeHead(307, { location: 'http://127.0.0.1:' + target.address().port }).end()
    else response.writeHead(200, { 'content-type': 'text/event-stream' }).end('data: ' + JSON.stringify({
      type: 'server-request', rpcId: 'owned-wait', payload: { type: 'approval/requested', toolName: 'browser_open_tab',
        callId: 'agent-fixture-14', sessionId: 'owned-session', approvalId: 'owned-approval',
        reason: 'Browser permissions: browsing. Action: browser_open_tab. ' + url },
    }) + '\n\n')
  })
  server.listen(0, '127.0.0.1'); await once(server, 'listening')
  try {
    const armed = approval.arm('agent-fixture-14', url, 'rejected')
    approval.stage('http://127.0.0.1:' + server.address().port, () => {})
    await armed
    await assert.rejects(approval.observed(), /fetch failed/u)
    assert.equal(followed, 0)
  } finally {
    approval.close()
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
    { type: 'tool/result', seq: index * 3 + 2, data: { message: { source: { callId: decision.callId } } } },
  ])
  const write = value => writeFileSync(join(sessions, 'owned.jsonl'), value.map(event => JSON.stringify(event)).join('\n') + '\n')
  try {
    write(events)
    assert.deepEqual(observePopupApprovalLog(directory, decisions, results), {
      explicitApprovalPairsReplayed: 2, approvalAndToolResultsSameSessionLog: true,
    })
    write(events.filter(event => event.type !== 'tool/result'))
    assert.throws(() => observePopupApprovalLog(directory, decisions, results))
    write(events.map(event => event.type === 'approval/decided' ? { ...event, data: { ...event.data, outcome: 'allowed-once' } } : event))
    assert.throws(() => observePopupApprovalLog(directory, decisions, results))
  } finally { rmSync(directory, { recursive: true, force: true }) }
})
