import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')

test('structured snapshots keep observed DOM indexes without reading body text', () => {
  const dom = new JSDOM('<h1>Orders</h1><button aria-label="Apply">Apply</button><input aria-label="Password" type="password" value="private-secret">', { runScripts: 'outside-only' })
  const { window } = dom
  window.HTMLElement.prototype.getBoundingClientRect = () => ({
    left: 0, top: 0, right: 100, bottom: 30, width: 100, height: 30,
  })
  window.HTMLElement.prototype.scrollIntoView = () => {}
  window.document.elementFromPoint = () => window.document.querySelector('button')
  Object.defineProperty(window.document.body, 'innerText', { get() { throw new Error('Unstructured body read') } })
  const run = window.eval(source)
  try {
    const snapshot = run({ method: 'snapshot', document: 1, structuredSnapshot: true })
    assert.equal(snapshot.text, '')
    assert.match(snapshot.content, /\[160\]<button> Apply/u)
    assert.ok(!JSON.stringify(snapshot).includes('private-secret'))
    let clicks = 0
    window.document.querySelector('button').addEventListener('click', () => clicks++)
    assert.equal(run({ method: 'click_element', document: 1, index: 160 }).success, true)
    assert.equal(window.__hydraBrowserClick.element, window.document.querySelector('button'))
    assert.equal(clicks, 0)
    assert.equal(run({ method: 'click_element', document: 2, index: 160 }).success, false)
    const replaced = window.document.querySelector('button')
    replaced.replaceWith(replaced.cloneNode(true))
    assert.equal(run({ method: 'click_element', document: 1, index: 160 }).success, false)
    const next = run({ method: 'snapshot', document: 2, structuredSnapshot: true })
    assert.match(next.content, /\[320\]<button> Apply/u)
    assert.equal(run({ method: 'click_element', document: 2, index: 320 }).success, true)
  } finally { window.close() }
})
