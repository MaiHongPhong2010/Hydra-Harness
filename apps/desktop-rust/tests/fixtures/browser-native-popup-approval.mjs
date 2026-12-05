// Resolve only the exact explicit-navigation approval while the smoke helper waits.
import assert from 'node:assert/strict'
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { zstdDecompressSync } from 'node:zlib'

export function popupApproval() {
  let pending, session, dispatch, failure
  const decisions = [], transport = []
  return {
    decisions,
    async arm(callId, url, outcome) {
      assert.equal(pending, undefined)
      assert.ok(['allowed-once', 'rejected'].includes(outcome))
      let release
      const arrived = new Promise(resolve => { release = resolve })
      pending = { callId, url, outcome, arrived: release }
      await Promise.race([arrived, new Promise((_, reject) => {
        pending.timer = setTimeout(() => reject(new Error('The popup approval helper did not enter its fixed hold')), 5000)
      })])
      clearTimeout(pending.timer)
    },
    stage(origin, send) {
      if (!pending) return false
      assert.equal(pending.send, undefined, 'Only one native helper may own an approval hold')
      pending.send = send
      pending.decision = decide(origin, pending, session, transport).then(value => {
        session = value.sessionId
        decisions.push(value)
        return value
      })
      const held = pending
      pending.decision.catch(error => { failure = String(error.stack ?? error); held.send(error) })
      if (pending.outcome === 'allowed-once') dispatch = pending
      pending.arrived()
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
      await dispatch.decision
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

async function decide(origin, expected, session, transport) {
  const address = new URL(origin)
  assert.equal(address.origin, origin)
  assert.equal(address.protocol, 'http:')
  assert.equal(address.hostname, '127.0.0.1')
  assert.ok(address.port)
  const cancellation = new AbortController()
  expected.controller = cancellation
  const timer = setTimeout(() => cancellation.abort(new Error('The explicit popup approval did not become ready')), 8000)
  let reader
  try {
    const response = await fetch(origin + '/api/events.mux', { signal: cancellation.signal, redirect: 'error' })
    transport.push({ endpoint: 'events.mux', status: response.status, contentType: response.headers.get('content-type') })
    assert.equal(response.status, 200)
    assert.match(response.headers.get('content-type'), /^text\/event-stream/u)
    reader = response.body.getReader()
    const decoder = new TextDecoder()
    let buffer = '', bytes = 0
    while (true) {
      const { value, done } = await reader.read()
      assert.equal(done, false, 'The approval stream ended before its exact request')
      bytes += value.length
      assert.ok(bytes <= 1_048_576, 'The approval fixture stream exceeded its bound')
      buffer += decoder.decode(value, { stream: true })
      let end
      while ((end = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, end).replace(/\r$/u, '')
        buffer = buffer.slice(end + 1)
        if (!line.startsWith('data: ')) continue
        const frame = JSON.parse(line.slice(6))
        const payload = frame.payload
        if (payload?.type === 'approval/requested' && transport.length < 8) transport.push({ type: frame.type,
          payloadType: payload.type, toolName: payload.toolName, callId: payload.callId, reason: payload.reason })
        if (payload?.type !== 'approval/requested' || payload.toolName !== 'browser_open_tab') continue
        assert.equal(frame.type, 'server-request')
        assert.equal(payload.callId, expected.callId)
        assert.equal(payload.reason, 'Browser permissions: browsing. Action: browser_open_tab. ' + expected.url)
        assert.equal(typeof payload.sessionId, 'string')
        assert.equal(typeof payload.approvalId, 'string')
        assert.equal(typeof frame.rpcId, 'string')
        if (session !== undefined) assert.equal(payload.sessionId, session)
        expected.answerStarted = true
        const reply = await fetch(origin + '/api/respond', {
          method: 'POST', headers: { 'content-type': 'application/json' }, signal: cancellation.signal, redirect: 'error',
          body: JSON.stringify({ type: 'client-response', rpcId: frame.rpcId, result: { ok: true,
            value: { sessionId: payload.sessionId, approvalId: payload.approvalId, outcome: expected.outcome } } }),
        })
        assert.equal(reply.status, 200)
        assert.deepEqual(await reply.json(), { accepted: true })
        return { sessionId: payload.sessionId, approvalId: payload.approvalId, rpcId: frame.rpcId,
          callId: payload.callId, url: expected.url, outcome: expected.outcome, accepted: true }
      }
    }
  } finally {
    clearTimeout(timer)
    cancellation.abort()
    await reader?.cancel().catch(() => {})
  }
}
