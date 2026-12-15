import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/system_links_bridge.js', import.meta.url), 'utf8')
const origin = 'http://127.0.0.1:34123'

class Element {
  constructor(anchor) { this.anchor = anchor }
  closest(selector) {
    assert.equal(selector, 'a[href]:not([download])')
    return this.anchor?.download ? null : this.anchor
  }
}

class HTMLAnchorElement extends Element {
  constructor(href, download = false, inChat = false) {
    super()
    this.anchor = this
    this.download = download
    this.inChat = inChat
    const url = new URL(href)
    this.href = url.href
    this.origin = url.origin
    this.protocol = url.protocol
  }
  closest(selector) {
    if (selector === '[data-conversation-scroll], [data-chat-anchor-key]') return this.inChat ? this : null
    return super.closest(selector)
  }
}

function install(routeLinksInSystem, reject) {
  const calls = []
  const alerts = []
  const listeners = new Map()
  const window = {
    addEventListener: (type, listener) => listeners.set(type, listener),
    alert: message => alerts.push(message),
    __TAURI_INTERNALS__: { async invoke(command, { url }) {
      assert.equal(command, 'open_system_link')
      calls.push(url)
      if (reject) throw new Error('failed to open')
    } },
  }
  runInNewContext(source, { routeLinksInSystem, window, Element, HTMLAnchorElement, location: { origin } })
  const click = (target, options = {}) => {
    const event = {
      type: 'click', button: 0, target, isTrusted: true, defaultPrevented: false,
      preventDefault() { this.defaultPrevented = true }, ...options,
    }
    listeners.get(event.type)?.(event)
    return event.defaultPrevented
  }
  return { window, click, calls, alerts }
}

test('Linux leaves ordinary clicks to the embedded Browser and can still open sign-in externally', async () => {
  const { window, click, calls } = install(false)
  assert.equal(click(new HTMLAnchorElement('https://example.test/')), false)
  await window.hydraOpenExternal('https://gemini.google.com/app')
  assert.deepEqual(calls, ['https://gemini.google.com/app'])
})

test('Windows and macOS route primary and middle clicks on external web links to the system', () => {
  const { click, calls } = install(true)
  const web = new HTMLAnchorElement('https://example.test/')
  assert.equal(click(new Element(web)), true)
  assert.equal(click(new HTMLAnchorElement('http://localhost:8080/'), { type: 'auxclick', button: 1 }), true)
  assert.equal(click(web, { isTrusted: false }), false)
  assert.equal(click(web, { defaultPrevented: true }), true)
  assert.equal(click(web, { type: 'auxclick', button: 2 }), false)
  assert.equal(click(new HTMLAnchorElement(`${origin}/?session=chat`)), false)
  assert.equal(click(new HTMLAnchorElement('https://example.test/report', true)), false)
  assert.equal(click(new HTMLAnchorElement('file:///fixture')), false)
  assert.deepEqual(calls, [web.href, 'http://localhost:8080/'])
})

test('leaves Agent links to the embedded Browser and preserves explicit system sign-in', async () => {
  const { window, click, calls } = install(true)
  const link = new HTMLAnchorElement('https://example.test/guide?q=1#details', false, true)
  assert.equal(click(link), true)
  window.hydraBrowser = { openLink() {} }
  assert.equal(click(new Element(link)), false)
  assert.equal(click(link, { type: 'auxclick', button: 1 }), false)
  assert.equal(click(new HTMLAnchorElement('https://example.test/notes')), true)
  await window.hydraOpenExternal('https://auth.openai.com/codex/device')
  assert.deepEqual(calls, [link.href, 'https://example.test/notes', 'https://auth.openai.com/codex/device'])
})

test('an opener failure is visible without disclosing the link', async () => {
  const { click, alerts } = install(true, true)
  click(new HTMLAnchorElement('https://example.test/'))
  await new Promise(resolve => setImmediate(resolve))
  assert.deepEqual(alerts, ['Could not open the system browser.'])
})
