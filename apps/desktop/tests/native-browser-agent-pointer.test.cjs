'use strict'

const assert = require('node:assert/strict')
const { test } = require('node:test')
const { validateAgentPointerEvidence } = require('../native-browser-agent-pointer.cjs')

function evidence() {
  const event = (type, target, extra = {}) => ({ type, target, trusted: true, key: '', value: '', ...extra })
  return {
    assignedTabId: 1,
    userTabId: 2,
    inventories: ['assigned', 'background-input', 'successor', 'recovered'].map(phase =>
      ({ phase, tabId: 1, activeTabId: 2, controlled: [1] })),
    pages: {
      agent: { page: 'agent', overflow: false, events: [
        event('pointermove', 'agent-pointer'), event('click', 'agent-pointer'), event('contextmenu', 'agent-pointer'),
        event('input', 'agent-entry', { value: 'abc' }), event('keydown', 'agent-entry', { key: 'Backspace' }),
        event('input', 'agent-entry', { value: 'ab' }), event('input', 'agent-entry', { value: 'Recovered' }),
      ] },
      user: { page: 'user', overflow: false, events: [] },
    },
    selection: { selectedText: 'ALPHA BETA GAMMA' },
    revoked: { pending: 'Browser cancelled', oldClient: 'Browser closed', oldIndex: 'The Browser index expired' },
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
  ]) {
    const value = evidence()
    corrupt(value)
    assert.throws(() => validateAgentPointerEvidence(value))
  }
})
