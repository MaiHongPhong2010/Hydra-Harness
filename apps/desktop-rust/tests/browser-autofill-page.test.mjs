import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_autofill_page.js', import.meta.url), 'utf8')

class Input {
  constructor(type = 'text', autocomplete = '', options = {}) {
    Object.assign(this, { type, autocomplete, disabled: false, readOnly: false, hidden: false,
      events: [], contents: '', form: null, ...options })
  }
  get value() { return this.contents }
  set value(value) { this.contents = value }
  getClientRects() { return this.hidden ? [] : [{}] }
  dispatchEvent(event) { this.events.push(event.type) }
  compareDocumentPosition() { return 4 }
}
class Textarea extends Input {
  get value() { return this.contents }
  set value(value) { this.contents = value }
}
class Select extends Input {
  get value() { return this.contents }
  set value(value) { this.contents = value }
}

function fill(inputs, command, options = {}) {
  const form = { querySelectorAll: () => inputs }
  for (const input of inputs) input.form = form
  const window = {}
  window.top = options.frame ? {} : window
  return runInNewContext(`${source}(command)`, {
    command: { expectedOrigin: 'https://fixture.invalid', x: 10, y: 10, ...command },
    window, location: { origin: options.origin ?? 'https://fixture.invalid' },
    document: { elementFromPoint: () => options.target ?? inputs[0], querySelectorAll: () => inputs },
    HTMLInputElement: Input, HTMLTextAreaElement: Textarea, HTMLSelectElement: Select,
    Node: { DOCUMENT_POSITION_FOLLOWING: 4 }, Event: class { constructor(type) { this.type = type } },
    getComputedStyle: element => ({ visibility: element.visibility ?? 'visible' }),
  })
}

test('saved login fills the selected form through native setters and returns no values', () => {
  const username = new Input('email', 'username')
  const password = new Input('password', 'current-password')
  Object.defineProperty(password, 'value', { set() { throw new Error('page setter intercepted') } })
  const result = fill([username, password], { kind: 'login', username: 'synthetic-user', password: 'synthetic-password' })
  assert.equal(result.filled, 2)
  assert.equal(username.contents, 'synthetic-user')
  assert.equal(password.contents, 'synthetic-password')
  assert.deepEqual(password.events, ['input', 'change'])
  assert.deepEqual(Object.keys(result), ['filled'])
})

test('origin changes, subframes, non-input targets and hidden or new-password forms do not fill', () => {
  const command = { kind: 'login', username: 'synthetic-user', password: 'synthetic-password' }
  for (const options of [{ origin: 'https://other.invalid' }, { frame: true }, { target: {} }]) {
    const password = new Input('password', 'current-password')
    assert.equal(fill([password], command, options).filled, 0)
    assert.equal(password.contents, '')
  }
  for (const options of [{ hidden: true }, { disabled: true }, { readOnly: true }, { visibility: 'hidden' }]) {
    const password = new Input('password', 'current-password', options)
    assert.equal(fill([password], command).filled, 0)
    assert.equal(password.contents, '')
  }
  const password = new Input('password', 'new-password')
  assert.equal(fill([password], command).filled, 0)
})

test('contact fill uses autocomplete field allowlist across input textarea and select', () => {
  const name = new Input('text', 'section-shipping shipping name')
  const address = new Textarea('textarea', 'address-line1')
  const country = new Select('select-one', 'country', { options: [{ value: 'VN' }] })
  const unknown = new Input('text', 'custom-field')
  const password = new Input('password', 'email')
  const locked = new Input('email', 'email', { readOnly: true })
  const result = fill([name, address, country, unknown, password, locked], { kind: 'contact', fields: {
    name: 'Synthetic Person', addressLine1: 'Fixture street', countryCode: 'VN', email: 'fixture@example.invalid',
  } })
  assert.equal(result.filled, 3)
  assert.equal(name.contents, 'Synthetic Person')
  assert.equal(address.contents, 'Fixture street')
  assert.equal(country.contents, 'VN')
  for (const input of [unknown, password, locked]) assert.equal(input.contents, '')
})
