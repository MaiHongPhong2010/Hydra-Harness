'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')
const { Script } = require('node:vm')
const { agentPointerFixture, validateAgentPointerEvidence, canonicalPointerAX } = require('../native-browser-agent-pointer.cjs')

test('both authored page scripts parse', () => {
  for (const user of [false, true]) new Script(agentPointerFixture(user).match(/<script>([\s\S]*)<\/script>/u)[1])
})

test('AX identity mapping preserves content, backend identity, child order and topology', () => {
  const first = [{ nodeId: 'a', childIds: ['b', 'c'], role: { value: 'RootWebArea' } },
    { nodeId: 'b', parentId: 'a', backendDOMNodeId: 8, name: { value: 'Agent button' } },
    { nodeId: 'c', parentId: 'a', backendDOMNodeId: 9, name: { value: 'Agent entry' } }]
  const renumbered = [{ ...first[0], nodeId: 'x', childIds: ['y', 'z'] },
    { ...first[1], nodeId: 'y', parentId: 'x' }, { ...first[2], nodeId: 'z', parentId: 'x' }]
  assert.deepEqual(canonicalPointerAX(first), canonicalPointerAX(renumbered))
  for (const change of [
    value => { value[1].name.value = 'Changed' },
    value => { value[1].backendDOMNodeId = 100 },
    value => { value[0].childIds.reverse() },
    value => { value[1].parentId = 'z' },
  ]) {
    const changed = structuredClone(renumbered)
    change(changed)
    assert.notDeepEqual(canonicalPointerAX(first), canonicalPointerAX(changed))
  }
  assert.throws(() => canonicalPointerAX([{ nodeId: 'a', childIds: ['missing'] }]))
})

function evidence() {
  const event = (type, target, extra = {}) => ({ type, target, trusted: true, key: '', value: '', ...extra })
  return {
    assignedTabId: 1,
    userTabId: 2,
    inventories: ['assigned', 'background-input', 'successor', 'recovered'].map(phase =>
      ({ phase, tabId: 1, activeTabId: 2, controlled: [1] })),
    pages: {
      agent: { page: 'agent', overflow: false, inflightResult: 'TypeError', events: [
        event('pointermove', 'agent-pointer'), event('click', 'agent-pointer'), event('click', 'agent-late'), event('contextmenu', 'agent-pointer'),
        event('input', 'agent-entry', { value: 'abc' }), event('keydown', 'agent-entry', { key: 'Backspace' }),
        event('input', 'agent-entry', { value: 'ab' }), event('input', 'agent-entry', { value: 'Recovered' }),
      ] },
      user: { page: 'user', overflow: false, events: [] },
    },
    selection: { selectedText: 'ALPHA BETA GAMMA' },
    revoked: { pending: 'Browser cancelled', oldClient: 'Browser closed', oldIndex: 'The Browser index expired' },
    lateCompletion: { beforeMarker: '', beforeFetch: { responseDestroyed: false, writableFinished: false },
      stoppedStatus: { running: false }, afterMarker: 'Late condition fulfilled',
      tabId: 1, activeTabId: 2, inflight: { path: '/agent-input-inflight', responseDestroyed: true, writableFinished: false } },
  }
}

test('the receipt requires tab ownership, native page input and fresh recovery', () => {
  assert.doesNotThrow(() => validateAgentPointerEvidence(evidence()))
  for (const corrupt of [
    value => { value.inventories[1].activeTabId = 1 },
    value => { value.inventories[1].controlled = [2] },
    value => { value.pages.user.events.push({ type: 'click', trusted: true, target: 'agent-pointer' }) },
    value => { value.pages.agent.events[0].trusted = false },
    value => { value.pages.agent.overflow = true },
    value => { value.pages.agent.events.pop() },
    value => { value.selection.selectedText = '' },
    value => { value.revoked.pending = 'Timed out waiting for the requested text condition' },
    value => { value.revoked.oldClient = 'Action completed' },
    value => { value.revoked.oldIndex = 'Action completed' },
    value => { value.lateCompletion.beforeMarker = 'Late condition fulfilled' },
    value => { value.lateCompletion.stoppedStatus.running = true },
    value => { value.lateCompletion.afterMarker = '' },
    value => { value.lateCompletion.inflight.writableFinished = true },
    value => { value.pages.agent.inflightResult = 'completed' },
  ]) {
    const value = evidence()
    corrupt(value)
    assert.throws(() => validateAgentPointerEvidence(value))
  }
})
