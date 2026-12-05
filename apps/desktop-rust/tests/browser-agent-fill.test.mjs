import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')
const clickSource = await readFile(new URL('../src/browser_agent_click.js', import.meta.url), 'utf8')
const markup = '<input id="first" aria-label="First"><input id="second" aria-label="Second">'
  + '<input id="check" type="checkbox"><input id="radio" type="radio">'
  + '<select id="choice"><option>First</option><option>Second</option><option disabled>Blocked</option></select>'
  + '<input id="password" type="password"><input id="file" type="file"><input id="locked" readonly><input id="disabled" disabled>'

function fixture() {
  const dom = new JSDOM(markup, { runScripts: 'outside-only' })
  const { window } = dom
  window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, right: 110, bottom: 60, width: 100, height: 40 })
  window.HTMLElement.prototype.scrollIntoView = () => {}
  const run = window.eval(source)
  const get = id => window.document.getElementById(id)
  return { dom, window, get, run, fill: field => run({ method: 'fill_field', document: 1, ...field }), validate: window.eval(clickSource) }
}

test('checked fills prepare one native click and confirm the exact requested state', () => {
  const { dom, window, get, fill, run, validate } = fixture()
  try {
    for (const [id, desired] of [['check', true], ['check', false], ['radio', true]]) {
      const element = get(id)
      window.document.elementFromPoint = () => element
      const point = fill({ target: '#' + id, text: String(desired) })
      assert.equal(point.fillChecked, desired)
      assert.equal(validate({ document: 1 }).success, true)
      assert.notEqual(element.checked, desired)
      element.click()
      assert.equal(run({ method: 'verify_fill', document: 1 }).success, true)
      assert.equal(element.checked, desired)
      assert.equal(fill({ target: '#' + id, text: String(desired) }).fillChecked, undefined)
    }
    assert.equal(fill({ target: '#radio', text: 'false' }).success, false)
    assert.equal(fill({ target: '#check', text: 'yes' }).success, false)
    assert.equal(run({ method: 'input_text', target: '#check', text: 'true' }).success, false)
    assert.equal(get('check').checked, false)
    assert.equal(get('check').value, 'on')
  } finally { dom.window.close() }
})

test('checked plans reject changed state, type, node, and missing post-click activation', () => {
  const { dom, window, get, fill, run, validate } = fixture()
  try {
    const element = get('check')
    window.document.elementFromPoint = () => element
    fill({ target: '#check', text: 'true' })
    element.checked = true
    assert.equal(validate({ document: 1 }).success, false)
    element.checked = false
    fill({ target: '#check', text: 'true' })
    element.type = 'submit'
    assert.equal(validate({ document: 1 }).success, false)
    element.type = 'checkbox'
    fill({ target: '#check', text: 'true' })
    assert.equal(run({ method: 'verify_fill', document: 1 }).success, false)
    fill({ target: '#check', text: 'true' })
    element.replaceWith(element.cloneNode())
    assert.equal(run({ method: 'verify_fill', document: 1 }).success, false)
    assert.equal(window.__hydraBrowserFill, undefined)
  } finally { dom.window.close() }
})

test('later CSS fields resolve after changes while detached observed indexes are rejected', () => {
  for (const indexed of [false, true]) {
    const { dom, window, get, run, fill } = fixture()
    try {
      run({ method: 'snapshot', document: 1 })
      const old = get('second')
      get('first').oninput = () => { old.replaceWith(old.cloneNode()) }
      assert.equal(fill({ target: '#first', text: 'alpha' }).success, true)
      const result = fill({ ...(indexed ? { index: 161 } : { target: '#second' }), text: 'beta' })
      assert.equal(result.success, !indexed)
      assert.equal(get('second').value, indexed ? '' : 'beta')
      assert.equal(old.value, '')
      assert.equal(old.isConnected, false)
    } finally { dom.window.close() }
  }
})

test('focus and input replacement cannot report a detached field as filled', () => {
  for (const event of ['focus', 'input']) {
    const { dom, get, fill } = fixture()
    try {
      const old = get('first')
      old.addEventListener(event, () => { const replacement = old.cloneNode(); replacement.value = ''; old.replaceWith(replacement) }, { once: true })
      assert.equal(fill({ target: '#first', text: 'wrong' }).success, false)
      assert.equal(get('first').value, '')
      if (event === 'focus') assert.equal(old.value, '')
    } finally { dom.window.close() }
  }
})

test('select filling shares enabled unique-label behavior and rejects a detached choice', () => {
  const { dom, get, fill, run } = fixture()
  try {
    const select = get('choice')
    assert.equal(fill({ target: '#choice', text: 'Second' }).success, true)
    assert.equal(select.value, 'Second')
    assert.equal(fill({ target: '#choice', text: 'Blocked' }).success, false)
    get('first').focus()
    select.addEventListener('focus', () => select.options[0].replaceWith(select.options[0].cloneNode(true)), { once: true })
    assert.equal(run({ method: 'select_option', target: '#choice', text: 'First' }).success, false)
    assert.equal(select.value, 'Second')
  } finally { dom.window.close() }
})

test('sensitive, missing, disabled and readonly fields remain unchanged; hovering a file input stays allowed', () => {
  const { dom, window, get, fill, run } = fixture()
  try {
    for (const id of ['password', 'file', 'locked', 'disabled', 'missing']) {
      assert.equal(fill({ target: '#' + id, text: 'private' }).success, false)
      if (get(id)) assert.equal(get(id).value, '')
    }
    window.document.elementFromPoint = () => get('file')
    assert.equal(run({ method: 'hover_element', target: '#file' }).success, true)
    assert.equal(run({ method: 'click_element', target: '#file' }).success, false)
  } finally { dom.window.close() }
})

test('headless Chromium activates checkbox and radio through trusted input in the assigned tab', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  try {
    const page = await browser.newPage()
    await page.setContent(markup + '<script>window.events=[];for(const id of ["check","radio"])document.getElementById(id).onchange=e=>events.push([id,e.isTrusted,e.target.checked]);</script>')
    const other = await browser.newPage()
    await other.setContent('<p>Unrelated tab</p>')
    const cdp = await page.context().newCDPSession(page)
    const frame = await cdp.send('Page.getFrameTree')
    const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frame.frameTree.frame.id, worldName: 'Hydra Agent' })
    const evaluate = async expression => (await cdp.send('Runtime.evaluate', { expression, contextId, returnByValue: true })).result.value
    const run = command => evaluate(`${source}(${JSON.stringify({ document: 1, ...command })})`)
    const validate = () => evaluate(`${clickSource}({document:1})`)
    for (const [target, text] of [['#check', 'true'], ['#check', 'false'], ['#radio', 'true']]) {
      const point = await run({ method: 'fill_field', target, text })
      assert.equal(point.success, true)
      for (const type of ['mouseMoved', 'mousePressed', 'mouseReleased']) {
        assert.equal((await validate()).success, true)
        await cdp.send('Input.dispatchMouseEvent', { type, x: point.x, y: point.y,
          ...(type === 'mouseMoved' ? {} : { button: 'left', buttons: type === 'mousePressed' ? 1 : 0, clickCount: 1 }) })
      }
      assert.equal((await run({ method: 'verify_fill' })).success, true)
    }
    assert.deepEqual(await page.evaluate(() => window.events), [['check', true, true], ['check', true, false], ['radio', true, true]])
    assert.equal(await other.locator('body').textContent(), 'Unrelated tab')
  } finally { await browser.close() }
})
