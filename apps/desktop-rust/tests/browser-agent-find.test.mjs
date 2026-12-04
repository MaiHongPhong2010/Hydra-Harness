import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_find.js', import.meta.url), 'utf8')
const page = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')

function fixture(html, document = 1) {
  const dom = new JSDOM(html, { url: 'https://example.test/first', runScripts: 'outside-only' })
  const { window } = dom
  window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, right: 110, bottom: 50, width: 100, height: 30 })
  window.document.elementFromPoint = () => window.document.querySelector('button')
  window.HTMLElement.prototype.scrollIntoView = () => {}
  const find = window.eval(source)
  const perform = window.eval(page)
  return { dom, window, run: command => perform({ document, ...command, find }) }
}
const ref = result => /\[ref=(e\d+f\d+)\]/u.exec(result.message)?.[1]

test('find returns bounded visible text and actionable refs without form values or hidden content', () => {
  const { dom, window, run } = fixture('Order status<button>Order completed</button><input aria-label="Order reference" value="private-value">'
    + '<input type="password" value="password-secret"><input type="hidden" value="hidden-secret">'
    + '<div hidden><span>Order hidden-marker</span></div><div style="display:none"><span>Order css-hidden</span></div>'
    + '<div aria-hidden="true"><span>Order aria-hidden</span></div><div style="opacity:0">Order transparent</div><script>Order script-secret</script>')
  try {
    const found = run({ method: 'find_element', text: 'order' })
    assert.equal(found.success, true)
    assert.match(found.message, /3 matching nodes/u)
    assert.match(found.message, /Order status/u)
    assert.match(found.message, /Order completed/u)
    assert.match(found.message, /Order reference/u)
    for (const hidden of ['private-value', 'password-secret', 'hidden-secret', 'hidden-marker', 'css-hidden', 'aria-hidden', 'transparent', 'script-secret']) {
      assert.ok(!found.message.includes(hidden), hidden)
    }
    let clicks = 0
    window.document.querySelector('button').addEventListener('click', () => clicks++)
    const button = run({ method: 'find_element', text: 'Order completed' })
    assert.equal(run({ method: 'click_element', target: ref(button) }).success, true)
    assert.equal(clicks, 0, 'Resolving a click must leave dispatch to native input')
  } finally { dom.window.close() }
})

test('find refs reject DOM replacement, text changes, same-document navigation and different documents', () => {
  const { dom, window, run } = fixture('<button>Save order</button>')
  try {
    const search = () => ref(run({ method: 'find_element', query: 'Save' }))
    let target = search()
    const button = window.document.querySelector('button')
    button.replaceWith(button.cloneNode(true))
    assert.equal(run({ method: 'click_element', target }).success, false)
    target = search()
    window.document.querySelector('button').firstChild.data = 'Save another order'
    assert.equal(run({ method: 'click_element', target }).success, false)
    target = search()
    window.history.pushState({}, '', '/second')
    assert.equal(run({ method: 'click_element', target }).success, false)
    target = search()
    assert.equal(run({ method: 'click_element', target, document: 2 }).success, false)
  } finally { dom.window.close() }
})

test('search accepts text aliases and regex, reports truncation and keeps at most twenty refs', () => {
  const { dom, run } = fixture('<p>invoice 731 approved</p>' + '<button>Order</button>'.repeat(60))
  try {
    assert.match(run({ method: 'find_element', regex: '/INVOICE \\d+/i' }).message, /invoice 731 approved/u)
    const found = run({ method: 'find_element', text: 'order' })
    assert.match(found.message, /20 matching nodes \(search truncated/u)
    assert.ok(found.message.length < 6000)
    const target = ref(found)
    run({ method: 'find_element', text: 'invoice' })
    assert.equal(run({ method: 'click_element', target }).success, false)
    for (const args of [{ text: '' }, { text: 'a', query: 'a' }, { regex: '[' }, { query: 'x'.repeat(257) }, {}]) {
      assert.equal(run({ method: 'find_element', ...args }).success, false)
    }
  } finally { dom.window.close() }
})

test('isolated tab contexts cannot resolve each other refs', () => {
  const first = fixture('<button>First tab</button>')
  const second = fixture('<button>Second tab</button>', 2)
  try {
    const target = ref(first.run({ method: 'find_element', text: 'First' }))
    assert.equal(second.run({ method: 'click_element', target }).success, false)
    assert.match(second.run({ method: 'find_element', query: 'Second' }).message, /Second tab/u)
    assert.equal(first.run({ method: 'click_element', target }).success, true)
  } finally { first.dom.window.close(); second.dom.window.close() }
})

test('only the trusted transient pointer host can change without expiring find refs', async () => {
  const { dom, window, run } = fixture('<button>Save</button>')
  try {
    const target = ref(run({ method: 'find_element', text: 'Save' }))
    const host = window.document.createElement('div')
    host.dataset.hydraAgentFeedback = ''
    host.setAttribute('aria-hidden', 'true')
    window.__hydraAgentFeedback = { host }
    window.document.documentElement.append(host)
    await Promise.resolve()
    assert.equal(run({ method: 'click_element', target }).success, true)
    host.remove()
    delete window.__hydraAgentFeedback
    await Promise.resolve()
    assert.equal(run({ method: 'click_element', target }).success, true)
    const fake = window.document.createElement('div')
    fake.dataset.hydraAgentFeedback = ''
    window.document.documentElement.append(fake)
    assert.equal(run({ method: 'click_element', target }).success, false)
  } finally { dom.window.close() }
})

test('large nodes report a partial search and snippet output remains bounded', () => {
  const { dom, run } = fixture('<p>' + 'x'.repeat(4096) + 'outside-budget</p>'
    + ('<button>' + 'Order '.repeat(100) + '</button>').repeat(30))
  try {
    const partial = run({ method: 'find_element', text: 'outside-budget' })
    assert.match(partial.message, /0 matching nodes \(search truncated/u)
    const found = run({ method: 'find_element', text: 'Order' })
    assert.match(found.message, /20 matching nodes/u)
    assert.ok(found.message.length < 6000)
  } finally { dom.window.close() }
})
