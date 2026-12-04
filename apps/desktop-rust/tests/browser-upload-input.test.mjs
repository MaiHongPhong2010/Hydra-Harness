import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')

test('uploads resolve observed file inputs and reject replaced controls and older documents', () => {
  const dom = new JSDOM('<fieldset><input id="document" type="file" hidden aria-label="Delivery document"></fieldset>', {
    runScripts: 'outside-only',
  })
  try {
    const run = dom.window.eval(source)
    const first = run({ method: 'snapshot', document: 1 })
    assert.match(first.content, /\[160\]<input> Delivery document/)
    assert.equal(run({ method: 'upload_input', document: 1, index: 160 }), dom.window.document.querySelector('#document'))
    assert.equal(run({ method: 'upload_input', document: 2, index: 160 }), null)

    const input = dom.window.document.querySelector('#document')
    input.disabled = true
    assert.equal(run({ method: 'upload_input', document: 1, index: 160 }), null)
    input.disabled = false
    const fieldset = dom.window.document.querySelector('fieldset')
    fieldset.disabled = true
    assert.equal(run({ method: 'upload_input', document: 1, index: 160 }), null)
    fieldset.disabled = false
    input.replaceWith(input.cloneNode())
    assert.equal(run({ method: 'upload_input', document: 1, index: 160 }), null)

    run({ method: 'snapshot', document: 1 })
    assert.equal(run({ method: 'upload_input', document: 1, index: 160 }), dom.window.document.querySelector('#document'))
    assert.equal(run({ method: 'click_element', document: 1, index: 160 }).success, false)
  } finally {
    dom.window.close()
  }
})
