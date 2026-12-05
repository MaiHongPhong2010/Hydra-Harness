import assert from 'node:assert/strict'
import { once } from 'node:events'
import { test } from 'node:test'
import { frameFormsFixture, interruptedFieldError, verifyInterruptedPage, verifyProviderReplay } from './fixtures/browser-native-frame-forms.mjs'

test('an unexecuted fixture cannot produce an acceptance receipt', async () => {
  const fixture = frameFormsFixture()
  try { assert.throws(() => fixture.check()) }
  finally { await fixture.close() }
})

test('owned page contains explicit foreign and opaque negatives and rejects root input evidence', async () => {
  const fixture = frameFormsFixture()
  try {
    fixture.server.listen(0, '127.0.0.1')
    await once(fixture.server, 'listening')
    const base = 'http://127.0.0.1:' + fixture.server.address().port
    fixture.setForeignOrigin('http://127.0.0.1:1')
    const page = await (await fetch(base + '/frames/top')).text()
    assert.match(page, /id="form" src="\/frames\/child/u)
    assert.match(page, /id="opaque" sandbox="allow-scripts"/u)
    assert.match(page, /id="foreign" src="http:\/\/127\.0\.0\.1:1/u)
    const result = await fetch(base + '/frames/event', { method: 'POST', body: JSON.stringify({
      generation: 'root', id: 'text', name: 'input', value: 'must-never', trusted: false,
    }) })
    assert.equal(result.status, 500)
    assert.throws(() => fixture.check(), /personal, main, opaque or foreign/u)
  } finally { await fixture.close() }
})

test('synthetic form fixture cannot relabel its DOM event as trusted keyboard proof', async () => {
  const fixture = frameFormsFixture()
  try {
    fixture.server.listen(0, '127.0.0.1')
    await once(fixture.server, 'listening')
    const result = await fetch('http://127.0.0.1:' + fixture.server.address().port + '/frames/event', {
      method: 'POST', body: JSON.stringify({ generation: 'initial', sequence: 1, id: 'text', name: 'input', value: 'direct', trusted: true }),
    })
    assert.equal(result.status, 500)
    assert.throws(() => fixture.check(), /must not claim trusted keyboard/u)
  } finally { await fixture.close() }
})

test('current error representation requires exact zero-confirmed stale refusal', () => {
  const current = 'Error: Batch stopped after confirming 0 of 2 fields. Earlier fields may already be applied. The iframe document or control changed. Observe the page again.'
  assert.match(current, interruptedFieldError)
  assert.doesNotMatch(current.replace('0 of 2', '1 of 2'), interruptedFieldError)
  assert.doesNotMatch(current.replace('Error:', 'Action failed:'), interruptedFieldError)
  assert.doesNotMatch('Filled 2 browser fields.', interruptedFieldError)
})

test('stale refusal also needs actual first input and unchanged second/root/foreign controls', () => {
  const first = { generation: 'initial', sequence: 1, id: 'text', name: 'input', value: 'replace-root', trusted: false }
  const state = { root: 'root', notes: 'notes' }
  assert.equal(verifyInterruptedPage('replace-root', 'notes', [first], state).firstEvent, first)
  assert.throws(() => verifyInterruptedPage('replace-root', 'notes', [], state), /actually trigger/u)
  assert.throws(() => verifyInterruptedPage('replace-root', 'notes', [first], { ...state, notes: 'must-never' }), /second field/u)
  assert.throws(() => verifyInterruptedPage('replace-root', 'notes', [first], { ...state, root: 'must-never' }), /main-document/u)
  assert.throws(() => verifyInterruptedPage('replace-root', 'notes', [first, { ...first, generation: 'foreign', value: 'must-never' }], state))
})

test('raw provider messages have no inferred flag while durable returned values and thrown errors keep separate flags', () => {
  const provider = new Map([
    ['structured', { role: 'tool', tool_call_id: 'structured', content: 'Action failed: unsupported control' }],
    ['thrown', { role: 'tool', tool_call_id: 'thrown', content: 'Error: document changed' }],
  ])
  const expected = new Map([
    ['structured', { text: provider.get('structured').content, isError: false }],
    ['thrown', { text: provider.get('thrown').content, isError: true }],
  ])
  const durable = [...provider].map(([id, message]) => ({ type: 'tool/result', data: { message: {
    source: { callId: id }, content: [{ type: 'tool-result', toolCallId: id,
      isError: expected.get(id).isError, content: [{ type: 'text', text: message.content }] }],
  } } }))
  assert.equal(Object.hasOwn(provider.get('structured'), 'isError'), false)
  assert.deepEqual(verifyProviderReplay(provider, expected, durable), { providerResultsReplayed: 2, durableFlagsVerified: 2 })
  durable[0].data.message.content[0].isError = true
  assert.throws(() => verifyProviderReplay(provider, expected, durable), /Durable flag differs/u)
  durable[0].data.message.content[0].isError = false
  durable[1].data.message.content[0].content[0].text = 'Changed projection'
  assert.throws(() => verifyProviderReplay(provider, expected, durable), /Provider-facing content/u)
})
