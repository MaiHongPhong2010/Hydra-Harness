import assert from 'node:assert/strict'
import test from 'node:test'
import { popupFixture } from './fixtures/browser-native-popups.mjs'

const tabs = value => ({ content: JSON.stringify(value) })
const root = { id: 4, active: true }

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
