// Resolve only the exact explicit-navigation approval while the smoke helper waits.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { createRequire } from 'node:module'
import { zstdDecompressSync } from 'node:zlib'

export function popupApproval(WebSocket) {
  let pending, session, dispatch, failure
  const decisions = [], transport = []
  return {
    decisions,
    async arm(callId, url, outcome) {
      assert.equal(pending, undefined)
      assert.ok(['allowed-once', 'rejected'].includes(outcome))
      let release, fail
      const arrived = new Promise((resolve, reject) => { release = resolve; fail = reject })
      const held = { callId, url, outcome, arrived: release, failed: fail }
      pending = held
      try {
        await Promise.race([arrived, new Promise((_, reject) => {
          held.timer = setTimeout(() => reject(new Error('The popup approval helper did not enter its fixed hold')), 5000)
        })])
      } finally { clearTimeout(held.timer) }
    },
    stage(origin, send) {
      if (!pending) return false
      assert.equal(pending.send, undefined, 'Only one native helper may own an approval hold')
      pending.send = send
      pending.decision = decide(origin, pending, session, transport, WebSocket).then(value => {
        session = value.sessionId
        decisions.push(value)
        return value
      })
      const held = pending
      pending.decision.catch(error => { failure = String(error.stack ?? error); held.failed(error); held.send(error) })
      if (pending.outcome === 'allowed-once') dispatch = pending
      return true
    },
    async observed() {
      assert.ok(pending?.send)
      await pending.decision
      const send = pending.send
      pending = undefined
      send()
    },
    async authorizedRequest() {
      assert.ok(dispatch?.send && dispatch.answerStarted)
      assert.equal(dispatch.requestClaimed, undefined)
      dispatch.requestClaimed = true
      return await dispatch.decision
    },
    diagnostics() { return { pending: pending && { callId: pending.callId, outcome: pending.outcome,
      held: Boolean(pending.send), answerStarted: Boolean(pending.answerStarted) }, failure, transport } },
    close() {
      clearTimeout(pending?.timer)
      pending?.controller?.abort()
      pending?.send?.()
      pending = undefined
      dispatch = undefined
    },
  }
}

export function resolvePopupSocket(cli) {
  const app = createRequire(cli).resolve('@hydraharness/harness-web-app')
  const connection = createRequire(app).resolve('@hydraharness/harness-client-connection')
  return createRequire(connection)('ws')
}

export function observePopupApprovalLog(home, decisions, results) {
  assert.equal(decisions.length, 2)
  assert.equal(decisions[0].sessionId, decisions[1].sessionId)
  const matched = []
  for (const file of readdirSync(join(home, 'sessions'), { recursive: true })) {
    if (!/\.jsonl(?:\.zstd)?$/u.test(file)) continue
    const bytes = readFileSync(join(home, 'sessions', file))
    const text = (file.endsWith('.zstd') ? zstdDecompressSync(bytes) : bytes).toString('utf8')
    const events = text.split('\n').filter(Boolean).map(line => JSON.parse(line))
    if (!decisions.some(decision => events.some(event => event.type === 'approval/asked' && event.data.id === decision.approvalId))) continue
    for (const decision of decisions) {
      const asked = events.filter(event => event.type === 'approval/asked' && event.data.id === decision.approvalId)
      const decided = events.filter(event => event.type === 'approval/decided' && event.data.id === decision.approvalId)
      assert.equal(asked.length, 1)
      assert.deepEqual(asked[0].data, { id: decision.approvalId, toolName: 'browser_open_tab', callId: decision.callId,
        reason: 'Browser permissions: browsing. Action: browser_open_tab. ' + decision.url })
      assert.equal(decided.length, 1)
      assert.deepEqual(decided[0].data, { id: decision.approvalId, outcome: decision.outcome })
      assert.ok(asked[0].seq < decided[0].seq)
    }
    for (const callId of results.keys()) assert.equal(events.filter(event =>
      event.type === 'tool/result' && event.data.message.source.callId === callId).length, 1)
    matched.push(file)
  }
  assert.equal(matched.length, 1)
  return { explicitApprovalPairsReplayed: 2, approvalAndToolResultsSameSessionLog: true }
}

export function popupSessionActivity(home) {
  const directory = join(home, 'sessions')
  if (!existsSync(directory)) return []
  const activity = []
  for (const file of readdirSync(directory, { recursive: true })) {
    if (!/\.jsonl(?:\.zstd)?$/u.test(file)) continue
    const bytes = readFileSync(join(directory, file))
    const text = (file.endsWith('.zstd') ? zstdDecompressSync(bytes) : bytes).toString('utf8')
    for (const line of text.split('\n').filter(Boolean)) {
      const event = JSON.parse(line)
      let data
      if (event.type === 'approval/asked' || event.type === 'approval/decided') data = event.data
      else if (event.type === 'tool/call') data = { callId: event.data.callId, name: event.data.name }
      else if (event.type === 'tool/result') {
        const message = event.data.message
        const result = message.content.find(block => block.type === 'tool-result')
        data = { callId: message.source.callId, isError: result?.isError,
          text: result?.content.filter(block => block.type === 'text').map(block => block.text).join('\n').slice(0, 512) }
      } else if (event.type === 'turn/end') data = { turn: event.data.turn, status: event.data.status, aborted: event.data.aborted }
      if (data) activity.push({ file, type: event.type, seq: event.seq, data })
    }
  }
  return activity.slice(-128)
}

async function decide(origin, expected, session, transport, WebSocket) {
  const address = new URL(origin)
  assert.equal(address.origin, origin)
  assert.equal(address.protocol, 'http:')
  assert.equal(address.hostname, '127.0.0.1')
  assert.ok(address.port)
  const cancellation = new AbortController()
  expected.controller = cancellation
  const timer = setTimeout(() => cancellation.abort(new Error('The explicit popup approval did not become ready')), 8000)
  let socket
  try {
    const Socket = WebSocket ?? resolvePopupSocket(process.env.HYDRA_TEST_CLI_ENTRY)
    socket = new Socket(origin.replace('http:', 'ws:') + '/api/events.mux', {
      origin, followRedirects: false, handshakeTimeout: 8000, maxPayload: 1_048_576,
    })
    let ready
    const matched = await new Promise((resolve, reject) => {
      let bytes = 0
      socket.once('open', () => {
        transport.push({ endpoint: 'events.mux', carrier: 'websocket', origin, open: true })
        ready = checkAsk(origin, cancellation.signal).then(() => {
          transport.push({ endpoint: 'settings.describe', browsing: 'ask', controlEnabled: true })
          expected.arrived()
        })
        ready.catch(reject)
      })
      socket.once('unexpected-response', (_request, response) => reject(new Error('Approval WebSocket upgrade refused: ' + response.statusCode)))
      socket.once('error', reject)
      socket.once('close', () => reject(new Error('The approval stream ended before its exact request')))
      cancellation.signal.addEventListener('abort', () => reject(cancellation.signal.reason), { once: true })
      socket.on('message', value => {
        try {
          bytes += value.length
          assert.ok(bytes <= 1_048_576, 'The approval fixture stream exceeded its bound')
          const frame = JSON.parse(value.toString())
          const payload = frame.payload
          if (payload?.type === 'approval/requested' && transport.length < 8) transport.push({ type: frame.type,
            payloadType: payload.type, toolName: payload.toolName, callId: payload.callId, reason: payload.reason })
          if (payload?.type !== 'approval/requested' || payload.toolName !== 'browser_open_tab') return
          assert.equal(frame.type, 'server-request')
          assert.equal(payload.callId, expected.callId)
          assert.equal(payload.reason, 'Browser permissions: browsing. Action: browser_open_tab. ' + expected.url)
          assert.equal(typeof payload.sessionId, 'string')
          assert.equal(typeof payload.approvalId, 'string')
          assert.equal(typeof frame.rpcId, 'string')
          if (session !== undefined) assert.equal(payload.sessionId, session)
          resolve(frame)
        } catch (error) { reject(error) }
      })
    })
    await ready
    const payload = matched.payload
    expected.answerStarted = true
    const reply = await fetch(origin + '/api/respond', {
      method: 'POST', headers: { 'content-type': 'application/json', Origin: origin }, signal: cancellation.signal, redirect: 'error',
      body: JSON.stringify({ type: 'client-response', rpcId: matched.rpcId, result: { ok: true,
        value: { sessionId: payload.sessionId, approvalId: payload.approvalId, outcome: expected.outcome } } }),
    })
    assert.equal(reply.status, 200)
    assert.deepEqual(await reply.json(), { accepted: true })
    return { sessionId: payload.sessionId, approvalId: payload.approvalId, rpcId: matched.rpcId,
      callId: payload.callId, url: expected.url, outcome: expected.outcome, accepted: true, carrier: 'websocket' }
  } finally {
    clearTimeout(timer)
    cancellation.abort()
    socket?.terminate()
  }
}

async function checkAsk(origin, signal) {
  const response = await fetch(origin + '/api/settings.describe', {
    method: 'POST', headers: { 'content-type': 'application/json', Origin: origin }, redirect: 'error', signal,
    body: JSON.stringify({ type: 'client-request', rpcId: 'popup-policy-settings', method: 'settings.describe', payload: {} }),
  })
  assert.equal(response.status, 200)
  const { result } = await response.json()
  assert.equal(result.ok, true)
  const settings = result.value.namespaces.find(row => row.ns === 'browser-electron').value
  assert.equal(settings.controlEnabled, true)
  assert.equal(settings.browserPermissions?.browsing ?? settings.navigationPolicy, 'ask')
}
