import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const ownerSource = await readFile(new URL('../src/browser_agent_frame_owner.js', import.meta.url), 'utf8')
const fieldSource = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')
const actionSource = await readFile(new URL('../src/browser_agent_frame_action.js', import.meta.url), 'utf8')

function fixture() {
  const dom = new JSDOM('<input id="text" value="root"><iframe id="form"></iframe>', {
    url: 'https://owned.example/top', runScripts: 'outside-only',
  })
  const { window } = dom
  const owner = window.document.querySelector('iframe')
  const child = owner.contentWindow
  child.document.body.innerHTML = '<input id="text" value="child"><textarea id="notes"></textarea>'
    + '<select id="choice"><option>First</option><option>Second</option><option disabled>Blocked</option></select>'
    + '<input id="check" type="checkbox"><input id="radio" type="radio"><input id="secret" type="password">'
    + '<input id="file" type="file"><input id="number" type="number"><div id="editor" contenteditable="true">draft</div>'
  for (const realm of [window, child]) {
    realm.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, top: 0, right: 100, bottom: 30, width: 100, height: 30 })
    realm.HTMLElement.prototype.scrollIntoView = () => {}
    const computed = realm.getComputedStyle.bind(realm)
    realm.getComputedStyle = element => {
      const style = computed(element)
      return { display: style.display, visibility: style.visibility || 'visible' }
    }
  }
  // jsdom keeps iframe about:blank; the owner read uses an authored same-origin document proxy.
  let childUrl = 'https://owned.example/form'
  let ready = 'complete'
  let accessible = true
  const childDocument = {
    get readyState() { return ready }, defaultView: child, get location() { return { href: childUrl } },
    get documentElement() { return child.document.documentElement },
  }
  Object.defineProperty(owner, 'contentDocument', { configurable: true, get: () => accessible ? childDocument : null })
  const resolve = window.eval(ownerSource)
  return {
    dom, window, owner, child, resolve, run: child.eval(fieldSource),
    setUrl(value) { childUrl = value }, setReady(value) { ready = value }, setAccessible(value) { accessible = value },
  }
}

test('one accessible loaded same-origin HTTP iframe is required and retained owner validation rejects changes', () => {
  const f = fixture()
  try {
    const scope = f.resolve.call(null, '#form')
    assert.equal(scope.owner, f.owner)
    assert.equal(f.resolve.call(scope, '#form', 'https://owned.example/form'), true)
    assert.equal(f.resolve.call(null, 'iframe['), null)
    assert.equal(f.resolve.call(null, '#text'), null)
    assert.equal(f.resolve.call(scope, '#form', 'https://owned.example/other'), null)
    for (const url of ['https://foreign.example/form', 'data:text/html,test', 'about:blank', 'https://name:secret@owned.example/form']) {
      f.setUrl(url)
      assert.equal(f.resolve.call(null, '#form'), null)
    }
    f.setUrl('https://owned.example/form')
    f.setAccessible(false)
    assert.equal(f.resolve.call(null, '#form'), null)
    f.setAccessible(true)
    f.setReady('loading')
    assert.equal(f.resolve.call(null, '#form'), null)
    f.setReady('complete')
    f.owner.setAttribute('sandbox', 'allow-scripts')
    assert.equal(f.resolve.call(null, '#form'), null)
    f.owner.setAttribute('sandbox', 'allow-scripts allow-same-origin')
    assert.equal(f.resolve.call(null, '#form').owner, f.owner)
    f.owner.hidden = true
    assert.equal(f.resolve.call(null, '#form'), null)
    f.owner.hidden = false
    f.owner.id = 'retained-owner'
    const replacement = f.owner.cloneNode()
    replacement.id = 'form'
    f.owner.after(replacement)
    assert.equal(f.resolve.call(scope, '#form', 'https://owned.example/form'), null)
    replacement.remove()
    f.owner.id = 'form'
    f.owner.after(f.owner.cloneNode())
    assert.equal(f.resolve.call(null, 'iframe'), null)
    f.owner.remove()
    assert.equal(f.resolve.call(scope, '#form', 'https://owned.example/form'), null)
  } finally { f.dom.window.close() }
})

test('retained iframe document and root reject same-loader document replacement', () => {
  const f = fixture()
  try {
    const scope = f.resolve.call(null, '#form')
    const document = f.child.document
    document.documentElement.replaceWith(document.documentElement.cloneNode(true))
    assert.equal(f.resolve.call(scope, '#form', 'https://owned.example/form'), null)
    const fresh = f.resolve.call(null, '#form')
    assert.equal(f.resolve.call(fresh, '#form', 'https://owned.example/form'), true)
    Object.defineProperty(f.owner, 'contentDocument', { get: () => ({
      readyState: 'complete', defaultView: f.child, location: { href: 'https://owned.example/form' }, documentElement: fresh.root,
    }) })
    assert.equal(f.resolve.call(fresh, '#form', 'https://owned.example/form'), null)
  } finally { f.dom.window.close() }
})

test('retained child callable rejects a replaced root before entering a field operation', () => {
  const f = fixture()
  try {
    const child = f.child
    Object.defineProperty(child.document, 'readyState', { value: 'complete' })
    const create = child.eval(actionSource)
    assert.equal(create(f.run, 'https://foreign.example/form'), null)
    const action = create(f.run, child.location.href)
    assert.equal(action({ method: 'fill_field', frameForm: true, target: '#text', text: 'retained' }).success, true)
    child.document.documentElement.replaceWith(child.document.documentElement.cloneNode(true))
    assert.equal(action({ method: 'fill_field', frameForm: true, target: '#text', text: 'must-never' }).success, false)
    assert.equal(child.document.querySelector('#text').value, 'retained')
  } finally { f.dom.window.close() }
})

test('child text and select actions retain exact DOM event data without main-document fallback', () => {
  const f = fixture()
  try {
    const events = []
    for (const name of ['input', 'change']) f.child.document.addEventListener(name, event => {
      events.push([event.target.id, event.type, event.target.value, event.isTrusted])
    })
    const run = args => f.run({ frameForm: true, document: 1, ...args })
    assert.equal(run({ method: 'input_text', target: '#text', text: 'new child' }).success, true)
    assert.equal(run({ method: 'fill_field', target: '#notes', text: 'line one\nline two' }).success, true)
    assert.equal(run({ method: 'fill_field', target: '#choice', text: 'Second' }).success, true)
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'First' }).success, true)
    assert.equal(f.window.document.querySelector('#text').value, 'root')
    assert.equal(run({ method: 'fill_field', target: '#missing', text: 'none' }).success, false)
    assert.deepEqual(events, [
      ['text', 'input', 'new child', false], ['text', 'change', 'new child', false],
      ['notes', 'input', 'line one\nline two', false], ['notes', 'change', 'line one\nline two', false],
      ['choice', 'input', 'Second', false], ['choice', 'change', 'Second', false],
      ['choice', 'input', 'First', false], ['choice', 'change', 'First', false],
    ])
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'Blocked' }).success, false)
  } finally { f.dom.window.close() }
})

test('frame forms refuse unsupported controls before focus, mutation or trusted input handoff', () => {
  const f = fixture()
  try {
    const doc = f.child.document
    const events = []
    for (const name of ['focusin', 'input', 'change', 'click']) doc.addEventListener(name, event => events.push(event.type))
    const editor = doc.querySelector('#editor')
    Object.defineProperty(editor, 'isContentEditable', { value: true })
    editor.setAttribute('aria-readonly', 'true')
    for (const target of ['#check', '#radio', '#secret', '#file', '#editor', '#number']) {
      const result = f.run({ method: 'fill_field', frameForm: true, document: 1, target, text: 'true' })
      assert.equal(result.success, false, target)
      assert.equal(result.editableText, undefined)
      assert.equal(result.fillChecked, undefined)
    }
    assert.deepEqual(events, [])
    assert.equal(doc.querySelector('#check').checked, false)
    assert.equal(doc.querySelector('#secret').value, '')
    assert.equal(doc.querySelector('#editor').textContent, 'draft')
    const field = doc.querySelector('#text')
    field.addEventListener('focus', () => { field.type = 'password' }, { once: true })
    assert.equal(f.run({ method: 'input_text', frameForm: true, target: '#text', text: 'secret' }).success, false)
    assert.equal(field.value, 'child')
    assert.equal(events.includes('input'), false)
  } finally { f.dom.window.close() }
})
