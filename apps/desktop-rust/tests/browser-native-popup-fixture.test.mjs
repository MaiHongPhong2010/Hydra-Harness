import assert from 'node:assert/strict'
import test from 'node:test'
import { parsePopupTabs, popupFixture } from './fixtures/browser-native-popups.mjs'

const tabs = value => ({ content: value.map(tab => `[${tab.id}] ${tab.active ? '(active) ' : ''}Agent fixture — http://127.0.0.1:5000/agent (complete)`).join('\n') })
const root = { id: 4, active: true }

test('Popup fixture reads actual rendered tab lines including a loading child', () => {
  assert.deepEqual(parsePopupTabs('[2] (active) Agent fixture — http://127.0.0.1:57638/agent (complete)\n[3]  — about:blank (loading)'), [
    { id: 2, active: true, title: 'Agent fixture', url: 'http://127.0.0.1:57638/agent', status: 'complete' },
    { id: 3, active: false, title: '', url: 'about:blank', status: 'loading' },
  ])
  assert.throws(() => parsePopupTabs('[{"id":2,"active":true}]'), /model-visible browser_tabs/u)
  assert.throws(() => parsePopupTabs('[2] Agent fixture — about:blank (loading)'), /1/u)
})

test('Popup fixture identifies the default Windows failure after the actual click result', () => {
  const fixture = popupFixture()
  fixture.observe(0, tabs([root]))
  fixture.observe(1, { content: 'Clicked element' })
  assert.throws(() => fixture.observe(2, tabs([root])), /Expected a same-origin popup after the trusted Agent input/u)
})

test('Popup fixture rejects changed assignment and profile transfer', () => {
  const fixture = popupFixture()
  fixture.observe(0, tabs([root]))
  fixture.observe(1, { content: 'Opened background popup tab 5' })
  assert.throws(() => fixture.observe(2, tabs([{ ...root, active: false }, { id: 5, active: true }])), /changed the Agent assignment/u)
  assert.throws(() => fixture.headers({ url: '/agent', headers: { cookie: 'popup-scope=personal' } }, false), /personal profile/u)
  assert.throws(() => fixture.headers({ url: '/history-personal?popup-check=1', headers: { cookie: 'popup-scope=agent' } }, true), /personal profile cookie/u)
  assert.deepEqual(fixture.actions().filter(([name]) => name === 'browser_click').map(([, args]) => args.target),
    ['#popup-link', '#child-apply', '#prepare-key-popup', '#blocked-popup'])
})
