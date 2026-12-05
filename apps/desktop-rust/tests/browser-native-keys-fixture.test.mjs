import assert from 'node:assert/strict'
import test from 'node:test'
import { expectedKeyReceipts, keyActions, verifyKeyReceipts } from './fixtures/browser-native-keys.mjs'

test('page keys include literal plus, shifted punctuation, modifiers and malformed chords', () => {
  assert.deepEqual(keyActions.filter(([name]) => name.startsWith('browser_press')).map(([, args]) => args.key),
    ['/', '+', 'Shift+1', 'Shift+/', 'Control+/', 'Control++', 'Control+Ctrl+/'])
  assert.equal(keyActions.find(([name, args]) => name === 'browser_press_key' && args.key === '+')?.[0], 'browser_press_key')
  assert.deepEqual(verifyKeyReceipts(expectedKeyReceipts().reverse(), []), { trustedKeyEvents: 6, personalKeyEvents: 0 })
})

test('page-key acceptance rejects wrong punctuation, untrusted input, extra or personal events', () => {
  for (const [field, value] of [['key', '1'], ['code', 'Digit9'], ['shift', false], ['trusted', false], ['target', 'other']]) {
    const receipts = expectedKeyReceipts()
    receipts[3][field] = value
    assert.throws(() => verifyKeyReceipts(receipts, []), /Trusted page key events/)
  }
  assert.throws(() => verifyKeyReceipts(expectedKeyReceipts().slice(1), []), /Trusted page key events/)
  assert.throws(() => verifyKeyReceipts([...expectedKeyReceipts(), expectedKeyReceipts()[1]], []), /Trusted page key events/)
  assert.throws(() => verifyKeyReceipts(expectedKeyReceipts(), [{}]), /personal Browser tab/)
})
