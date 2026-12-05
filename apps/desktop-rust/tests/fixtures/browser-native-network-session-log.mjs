// Read only the fixture's ordinary session and prove its exact cancelled tool/turn pair.
import assert from 'node:assert/strict'
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { zstdDecompressSync } from 'node:zlib'

export function sessionAbortProof(events, { sessionId, tabId, index }) {
  if (events[0]?.type !== 'session' || events[0].id !== sessionId) return undefined
  const callId = 'network-pendingsession-0'
  const calls = events.filter(event => event.type === 'tool/call' && event.data.callId === callId)
  assert.ok(calls.length <= 1, 'The cancellation fixture call must be unique')
  if (!calls.length) return undefined
  const call = calls[0], turn = call.data.turn
  assert.equal(call.data.name, 'browser_network_request')
  const args = typeof call.data.arguments === 'string' ? JSON.parse(call.data.arguments) : call.data.arguments
  assert.equal(args.tab_id, tabId); assert.equal(args.index, index)
  const result = events.find(event => event.type === 'tool/result' && event.data.message.source.callId === callId)
  const end = events.find(event => event.type === 'turn/end' && event.data.turn === turn)
  if (!result || !end) return undefined
  assert.equal(result.data.turn, turn)
  assert.deepEqual(result.data.message.content, [{ type: 'tool-result', toolCallId: callId, isError: true,
    content: [{ type: 'text', text: 'Error: browser action cancelled' }] }])
  assert.deepEqual(end.data.reason, { kind: 'aborted', reason: { kind: 'user' } })
  assert.ok(call.seq < result.seq && result.seq < end.seq)
  return { sessionId, tabId, turn, callId, callSeq: call.seq, resultSeq: result.seq, endSeq: end.seq,
    resultText: 'Error: browser action cancelled', userAbortedTurn: true }
}

export function observeSessionAbort(home, target) {
  const directory = join(home, 'sessions')
  if (!existsSync(directory)) return undefined
  const files = readdirSync(directory, { recursive: true }).filter(file => /\.jsonl(?:\.zstd)?$/u.test(file))
  assert.ok(files.length <= 32)
  const matches = []
  for (const file of files) {
    const path = join(directory, file)
    assert.ok(statSync(path).size <= 8 * 1024 * 1024)
    const raw = readFileSync(path)
    let text
    try { text = (file.endsWith('.zstd') ? zstdDecompressSync(raw) : raw).toString('utf8') }
    catch (error) {
      // A live compressed append may end within its next frame. It must decode before proof is accepted.
      if (file.endsWith('.zstd') && error.code === 'Z_BUF_ERROR') continue
      throw error
    }
    const complete = text.slice(0, text.lastIndexOf('\n') + 1)
    const events = complete.split('\n').filter(Boolean).map(line => JSON.parse(line))
    const proof = sessionAbortProof(events, target)
    if (proof) matches.push(proof)
  }
  assert.ok(matches.length <= 1, 'The cancelled session has duplicate physical logs')
  return matches[0]
}
