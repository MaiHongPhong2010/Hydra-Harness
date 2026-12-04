import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_click.js', import.meta.url), 'utf8')
const pageSource = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')
const findSource = await readFile(new URL('../src/browser_agent_find.js', import.meta.url), 'utf8')

test('click preparation retains exact node identity and rejects covered, disabled, file and stale targets', () => {
  const dom = new JSDOM('<button id="target">Save</button><label for="file">File</label><input id="file" type="file">', { runScripts: 'outside-only' })
  try {
    const { window } = dom
    window.HTMLElement.prototype.scrollIntoView = () => {}
    window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, right: 110, bottom: 60, width: 100, height: 40 })
    const button = window.document.querySelector('button')
    window.document.elementFromPoint = () => button
    const run = window.eval(pageSource), validate = window.eval(source)
    let clicked = false
    button.onclick = () => { clicked = true }
    run({ method: 'snapshot', document: 1 })
    const point = run({ method: 'click_element', document: 1, index: 160 })
    assert.equal(point.success, true)
    assert.equal(point.x, 60)
    assert.equal(clicked, false)
    assert.equal(validate({ document: 1 }).success, true)
    button.replaceWith(button.cloneNode(true))
    assert.equal(validate({ document: 1 }).success, false)
    assert.equal(run({ method: 'click_element', document: 2, index: 160 }).success, false)
    assert.equal(run({ method: 'click_element', document: 1, target: 'label' }).success, false)
    const replacement = window.document.querySelector('button')
    window.document.elementFromPoint = () => replacement
    assert.equal(run({ method: 'click_element', document: 1, target: '#target' }).success, true)
    window.document.elementFromPoint = () => window.document.body
    assert.equal(validate({ document: 1 }).success, false)
    assert.equal(run({ method: 'click_element', document: 1, target: '#target' }).success, false)
    replacement.disabled = true
    assert.equal(run({ method: 'click_element', document: 1, target: '#target' }).success, false)
    validate({ clear: true })
    assert.equal(window.__hydraBrowserClick, undefined)
  } finally { dom.window.close() }
})

test('headless Chromium sends trusted pointer and mouse input into the assigned background tab', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  try {
    const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
    await page.setContent('<button id="target" style="position:absolute;left:20px;top:30px;width:120px;height:40px">Save</button><script>window.events=[];for(const type of ["pointerdown","mousedown","pointerup","mouseup","click"])document.getElementById("target").addEventListener(type,event=>events.push([type,event.isTrusted,event.buttons]));</script>')
    const other = await browser.newPage()
    await other.setContent('<p>Unrelated tab</p>')
    const cdp = await page.context().newCDPSession(page)
    const frame = await cdp.send('Page.getFrameTree')
    const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frame.frameTree.frame.id, worldName: 'Hydra Agent' })
    const evaluate = async expression => (await cdp.send('Runtime.evaluate', { expression, contextId, returnByValue: true })).result.value
    const resolve = command => evaluate(`${pageSource}(Object.assign(${JSON.stringify({ document: 1, ...command })},{find:${findSource}}))`)
    const validate = () => evaluate(`${source}({document:1})`)
    await resolve({ method: 'snapshot' })
    const found = await resolve({ method: 'find_element', text: 'Save' })
    const findRef = /\[ref=(e\d+f\d+)\]/u.exec(found.message)[1]
    for (const target of [{ index: 160 }, { target: '#target' }, { target: findRef }]) {
      const point = await resolve({ method: 'click_element', ...target })
      assert.equal(point.success, true)
      assert.equal((await validate()).success, true)
      await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: point.x, y: point.y })
      assert.equal((await validate()).success, true)
      await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: point.x, y: point.y, button: 'left', buttons: 1, clickCount: 1 })
      assert.equal((await validate()).success, true)
      await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: point.x, y: point.y, button: 'left', buttons: 0, clickCount: 1 })
    }
    const events = await page.evaluate(() => window.events)
    assert.equal(events.filter(([name]) => name === 'click').length, 3)
    assert.equal(events.every(([, trusted]) => trusted), true)
    assert.deepEqual(events.slice(0, 5).map(([name]) => name), ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click'])
    assert.equal(await other.locator('body').textContent(), 'Unrelated tab')
    await page.evaluate(() => {
      const overlay = document.createElement('div')
      overlay.style.cssText = 'position:fixed;inset:0;z-index:10000'
      document.body.append(overlay)
    })
    assert.equal((await resolve({ method: 'click_element', target: '#target' })).success, false)
    assert.equal((await validate()).success, false)
    await page.evaluate(() => document.body.lastElementChild.remove())
    await resolve({ method: 'click_element', target: '#target' })
    await page.evaluate(() => { const target = document.getElementById('target'); target.replaceWith(target.cloneNode(true)) })
    assert.equal((await validate()).success, false)
    await page.locator('#target').evaluate(node => { node.onpointerdown = () => alert('Pointer dialog'); node.onclick = () => { window.clickedAfterDialog = true } })
    const point = await resolve({ method: 'click_element', target: '#target' })
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: point.x, y: point.y })
    const dialogOpened = once(page, 'dialog')
    const down = cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: point.x, y: point.y, button: 'left', buttons: 1, clickCount: 1 })
    const [dialog] = await dialogOpened
    await dialog.dismiss()
    await down
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: -1, y: -1, button: 'left', buttons: 0, clickCount: 1 })
    assert.equal(await page.evaluate(() => window.clickedAfterDialog === true), false)
  } finally { await browser.close() }
})
