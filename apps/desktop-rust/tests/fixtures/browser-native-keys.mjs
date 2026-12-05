// Fixed page-key evidence for the isolated WebView2 Browser fixture.
import assert from 'node:assert/strict'

export const keyActions = [
  ['browser_click', { target: '#apply' }],
  ['browser_press', { key: '/' }],
  ['browser_click', { target: '#keys-input' }],
  ['browser_press_key', { key: '+' }],
  ['browser_press', { key: 'Shift+1' }],
  ['browser_press', { key: 'Shift+/' }],
  ['browser_press', { key: 'Control+/' }],
  ['browser_press', { key: 'Control++' }],
  ['browser_press', { key: 'Control+Ctrl+/' }],
  ['browser_wait_for', { text: 'Key value +!?', time: 2 }],
]

export const keyControls = '<div id="key-search" hidden><input id="keys-input" aria-label="Page keys"><output id="key-value">Key value pending</output></div>'

function installKeys() {
  let sequence = 0
  const field = document.getElementById('keys-input')
  document.addEventListener('keydown', event => {
    void fetch('/key-receipt', { method: 'POST', body: JSON.stringify({ sequence: sequence++,
      key: event.key, code: event.code, shift: event.shiftKey, control: event.ctrlKey,
      alt: event.altKey, meta: event.metaKey, trusted: event.isTrusted, target: event.target.id,
    }) })
    if (event.key === '/') {
      event.preventDefault()
      if (!event.ctrlKey) document.getElementById('key-search').hidden = false
    }
  })
  field.addEventListener('input', () => {
    document.getElementById('key-value').textContent = 'Key value ' + field.value
  })
}

export const keyScript = `(${installKeys.toString()})();`

export function expectedKeyReceipts() {
  return [
    ['Enter', 'Enter', false, false, 'value'],
    ['/', 'Slash', false, false, 'apply'],
    ['+', 'Equal', false, false, 'keys-input'],
    ['!', 'Digit1', true, false, 'keys-input'],
    ['?', 'Slash', true, false, 'keys-input'],
    ['/', 'Slash', false, true, 'keys-input'],
  ].map(([key, code, shift, control, target], sequence) => ({ sequence,
    key, code, shift, control, target, alt: false, meta: false, trusted: true,
  }))
}

export function verifyKeyReceipts(keys, personal) {
  assert.deepEqual(personal, [], 'Agent keys reached the personal Browser tab')
  assert.deepEqual([...keys].sort((a, b) => a.sequence - b.sequence), expectedKeyReceipts(),
    'Trusted page key events differ from the requested Browser actions')
  return { trustedKeyEvents: keys.length, personalKeyEvents: personal.length }
}
