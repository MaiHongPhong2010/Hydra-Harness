// Disposable log checks do not execute the Host, WebView2 or a model.
import assert from 'node:assert/strict'
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { zstdCompressSync } from 'node:zlib'
import { sessionAbortProof, observeSessionAbort } from './fixtures/browser-native-network-session-log.mjs'

const target = { sessionId: 'owned-session', tabId: 3, index: 19 }
function events() {
  return [{ type: 'session', id: target.sessionId },
    { type: 'tool/call', seq: 10, data: { turn: 2, name: 'browser_network_request', callId: 'network-pendingsession-0', arguments: { tab_id: 3, index: 19 } } },
    { type: 'tool/result', seq: 11, data: { turn: 2, message: { source: { callId: 'network-pendingsession-0' }, content: [
      { type: 'tool-result', toolCallId: 'network-pendingsession-0', isError: true, content: [{ type: 'text', text: 'Error: browser action cancelled' }] },
    ] } } },
    { type: 'turn/end', seq: 12, data: { turn: 2, reason: { kind: 'aborted', reason: { kind: 'user' } } } }]
}

test('only a matching session, assigned read and ordered user-aborted turn supply proof', () => {
  assert.equal(sessionAbortProof(events(), target).userAbortedTurn, true)
  assert.equal(sessionAbortProof(events(), { ...target, sessionId: 'other-session' }), undefined)
  assert.equal(sessionAbortProof(events().slice(0, -1), target), undefined)
  assert.throws(() => sessionAbortProof(events(), { ...target, tabId: 4 }))
  assert.throws(() => sessionAbortProof(events(), { ...target, index: 20 }))
  for (const change of [rows => { rows[3].data.reason = { kind: 'completed' } },
    rows => { rows[3].data.reason.reason.kind = 'hook' },
    rows => { rows[2].data.message.content[0].isError = false },
    rows => { rows[2].data.message.content[0].content[0].text = 'Retired network evidence' },
    rows => { rows[2].data.turn = 3 }, rows => { rows[2].seq = 13 }]) {
    const rows = events(); change(rows)
    assert.throws(() => sessionAbortProof(rows, target))
  }
})

for (const compressed of [false, true]) test('live log waits for a complete append: compressed=' + compressed, t => {
  const home = mkdtempSync(join(tmpdir(), 'hydra-network-session-log-'))
  t.after(() => rmSync(home, { recursive: true, force: true }))
  mkdirSync(join(home, 'sessions'))
  const file = join(home, 'sessions', compressed ? 'session.jsonl.zstd' : 'session.jsonl')
  const text = events().map(event => JSON.stringify(event)).join('\n') + '\n'
  const full = compressed ? zstdCompressSync(Buffer.from(text)) : Buffer.from(text)
  writeFileSync(file, full.subarray(0, full.length - 2))
  assert.equal(observeSessionAbort(home, target), undefined)
  writeFileSync(file, full)
  assert.equal(observeSessionAbort(home, target).resultText, 'Error: browser action cancelled')
})
