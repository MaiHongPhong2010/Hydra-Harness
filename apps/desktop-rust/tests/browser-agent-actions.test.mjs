import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')
function fixture() {
  const dom = new JSDOM('<input id="text" value="hello" aria-label="Text"><input id="secret" type="password">'
    + '<button id="button">Hover</button><div id="covered">Covered</div><div id="text-block">Selectable text</div>'
    + '<select id="choice"><option>First</option><option>Second</option><option disabled>Blocked</option></select>', { runScripts: 'outside-only' })
  const { window } = dom
  window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, right: 110, bottom: 60, width: 100, height: 40 })
  window.HTMLElement.prototype.scrollIntoView = () => {}
  return { dom, window, run: window.eval(source) }
}

test('dropdown selection reports real input/change and rejects disabled or ambiguous options', () => {
  const { dom, window, run } = fixture()
  try {
    const select = window.document.querySelector('select')
    const events = []
    for (const name of ['input', 'change']) select.addEventListener(name, () => events.push(name))
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'Second' }).success, true)
    assert.equal(select.value, 'Second')
    assert.deepEqual(events, ['input', 'change'])
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'Blocked' }).success, false)
    select.append(select.options[1].cloneNode(true))
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'Second' }).success, false)
    select.disabled = true
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'First' }).success, false)
  } finally { dom.window.close() }
})

test('horizontal and element scrolling reject stale refs and invalid distances', () => {
  const { dom, window, run } = fixture()
  try {
    run({ method: 'snapshot', document: 1 })
    const calls = []
    const input = window.document.querySelector('#text')
    const pane = window.document.body
    pane.style.overflowX = 'auto'
    Object.defineProperties(pane, { clientWidth: { value: 100 }, scrollWidth: { value: 1000 } })
    pane.scrollLeft = 100
    pane.scrollBy = args => { calls.push({ ...args }); pane.scrollLeft += args.left }
    assert.equal(run({ method: 'scroll_horizontally', document: 1, index: 160, right: false, pixels: 50 }).success, true)
    assert.deepEqual(calls, [{ left: -50, top: 0, behavior: 'instant' }])
    assert.equal(pane.scrollLeft, 50)
    assert.equal(run({ method: 'scroll', document: 1, index: 160, down: true, pixels: -1 }).success, false)
    assert.equal(run({ method: 'scroll', document: 2, index: 160, down: true, pixels: 50 }).success, false)
    input.remove()
    assert.equal(run({ method: 'scroll', document: 1, index: 160, down: true, pixels: 50 }).success, false)
    assert.deepEqual(calls, [{ left: -50, top: 0, behavior: 'instant' }])
  } finally { dom.window.close() }
})

test('hover resolves a visible hit-tested point without moving the system mouse', () => {
  const { dom, window, run } = fixture()
  try {
    const button = window.document.querySelector('#button')
    window.document.elementFromPoint = () => button
    assert.deepEqual(JSON.parse(JSON.stringify(run({ method: 'hover_element', target: '#button' }))), { success: true, x: 60, y: 40 })
    window.document.elementFromPoint = () => window.document.querySelector('#covered')
    assert.equal(run({ method: 'hover_element', target: '#button' }).success, false)
  } finally { dom.window.close() }
})

test('text selection uses the document and input selection but rejects password fields', () => {
  const { dom, window, run } = fixture()
  try {
    assert.deepEqual(JSON.parse(JSON.stringify(run({ method: 'select_text', target: '#text-block' }))), {
      success: true, message: 'Selected text: "Selectable text".', selectedText: 'Selectable text',
    })
    assert.equal(window.getSelection().toString(), 'Selectable text')
    assert.equal(run({ method: 'select_text', target: '#text' }).selectedText, 'hello')
    const input = window.document.querySelector('#text')
    assert.equal(input.selectionStart, 0)
    assert.equal(input.selectionEnd, 5)
    assert.equal(run({ method: 'select_text', target: '#secret' }).success, false)
    assert.equal(run({ method: 'select_text', startX: -1 }).success, false)
    run({ method: 'input_text', target: '#text', text: 'focused' })
    assert.equal(window.document.activeElement, input)
  } finally { dom.window.close() }
})

test('text selection reads readonly controls and rejects empty, unsupported or replaced targets', () => {
  const { dom, window, run } = fixture()
  try {
    const input = window.document.querySelector('#text')
    input.readOnly = true
    assert.equal(run({ method: 'select_text', target: '#text' }).selectedText, 'hello')
    assert.equal(input.value, 'hello')
    input.value = ''
    const empty = run({ method: 'select_text', target: '#text' })
    assert.equal(empty.success, false)
    assert.equal(empty.selectedText, '')
    input.type = 'number'
    assert.equal(run({ method: 'select_text', target: '#text' }).success, false)
    input.type = 'text'
    input.value = 'old draft'
    input.readOnly = false
    window.document.querySelector('#button').focus()
    input.onfocus = () => {
      const next = input.cloneNode()
      next.value = 'replacement'
      input.replaceWith(next)
      next.focus()
    }
    assert.equal(run({ method: 'select_text', target: '#text' }).success, false)
    assert.equal(input.isConnected, false)
    assert.equal(window.document.querySelector('#text').value, 'replacement')
    assert.equal(window.document.querySelector('#text').selectionStart, window.document.querySelector('#text').selectionEnd)
  } finally { dom.window.close() }
})

test('coordinate text selection reports the resulting range and rejects a stale observed target', () => {
  const { dom, window, run } = fixture()
  try {
    const text = window.document.querySelector('#text-block')
    window.document.caretRangeFromPoint = x => {
      const range = window.document.createRange()
      range.setStart(text.firstChild, x === 10 ? 0 : 10)
      return range
    }
    const result = run({ method: 'select_text', startX: 10, startY: 10, endX: 100, endY: 10 })
    assert.equal(result.selectedText, 'Selectable')
    assert.equal(window.getSelection().toString(), result.selectedText)
    run({ method: 'snapshot', document: 1 })
    const input = window.document.querySelector('#text')
    input.replaceWith(input.cloneNode())
    assert.equal(run({ method: 'select_text', index: 160, document: 1 }).success, false)
  } finally { dom.window.close() }
})

test('text selection rejects a target detached while selecting and a page that changes its selection', () => {
  for (const change of ['detach', 'collapse']) {
    const { dom, window, run } = fixture()
    try {
      const input = window.document.querySelector('#text')
      const select = input.select.bind(input)
      input.select = () => {
        select()
        if (change === 'detach') input.replaceWith(input.cloneNode())
        else input.setSelectionRange(0, 0)
      }
      assert.equal(run({ method: 'select_text', target: '#text' }).success, false)
    } finally { dom.window.close() }
  }
})

test('text selection excludes a field that becomes sensitive while focusing or selecting', () => {
  for (const phase of ['focus', 'select']) {
    const { dom, window, run } = fixture()
    try {
      const input = window.document.querySelector('#text')
      if (phase === 'focus') input.onfocus = () => { input.type = 'password' }
      else {
        const select = input.select.bind(input)
        input.select = () => { select(); input.type = 'password' }
      }
      const result = run({ method: 'select_text', target: '#text' })
      assert.equal(result.success, false)
      assert.equal(result.selectedText, undefined)
    } finally { dom.window.close() }
  }
})
