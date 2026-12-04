import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_drag.js', import.meta.url), 'utf8')
const snapshot = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')

function fixture() {
  const dom = new JSDOM('<button id="from" draggable="true">Card</button><button id="to">Target</button>', { runScripts: 'outside-only' })
  const { window } = dom
  window.HTMLElement.prototype.scrollIntoView = () => {}
  window.HTMLElement.prototype.getBoundingClientRect = function () {
    const left = this.id === 'from' ? 10 : 210
    return { left, top: 20, right: left + 100, bottom: 60, width: 100, height: 40 }
  }
  window.document.elementFromPoint = x => window.document.getElementById(x < 150 ? 'from' : 'to')
  window.eval(snapshot)({ method: 'snapshot', document: 1 })
  return { dom, window, run: window.eval(source) }
}

test('drag resolves same-document refs, checks coverage and rejects stale or replaced targets', () => {
  const { dom, window, run } = fixture()
  const prepare = () => run({ phase: 'prepare', document: 1, startIndex: 160, endIndex: 161 })
  try {
    assert.equal(prepare().success, true)
    assert.equal(run({ phase: 'start', document: 1 }).success, true)
    assert.equal(run({ phase: 'validate', document: 2 }).success, false)
    assert.equal(run({ phase: 'prepare', document: 2, startIndex: 160, endIndex: 161 }).success, false)
    window.document.getElementById('to').disabled = true
    assert.equal(prepare().success, false)
    window.document.getElementById('to').disabled = false
    assert.equal(prepare().success, true)
    window.document.getElementById('to').replaceWith(window.document.getElementById('to').cloneNode(true))
    assert.equal(run({ phase: 'validate', document: 1 }).success, false)
    window.eval(snapshot)({ method: 'snapshot', document: 1 })
    window.document.elementFromPoint = () => window.document.body
    assert.equal(prepare().success, false)
  } finally { dom.window.close() }
})

test('drag excludes file inputs and clears retained targets', () => {
  const { dom, window, run } = fixture()
  try {
    assert.equal(run({ phase: 'prepare', document: 1, startIndex: 160, endIndex: 161 }).success, true)
    run({ phase: 'clear' })
    assert.equal(window.__hydraBrowserDrag, undefined)
    assert.equal(run({ phase: 'validate', document: 1 }).success, false)
    const file = window.document.createElement('input')
    file.type = 'file'
    window.document.body.prepend(file)
    window.eval(snapshot)({ method: 'snapshot', document: 1 })
    assert.equal(run({ phase: 'prepare', document: 1, startIndex: 160, endIndex: 161 }).success, false)
  } finally { dom.window.close() }
})

test('headless Chromium performs trusted pointer and HTML drag gestures in the assigned background tab', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  try {
    for (const html of [false, true]) {
      const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
      await page.setContent(`<style>button{position:absolute;top:20px;width:100px;height:40px}#from{left:10px}#to{left:210px}</style>
        <button id="from" ${html ? 'draggable="true"' : ''}>Card</button><button id="to">Target</button><script>
        const from=document.getElementById('from'),to=document.getElementById('to');
        let held=false;
        from.onpointerdown=event=>{held=event.isTrusted};
        onpointerup=event=>{if(held && event.isTrusted && event.target===to) document.body.dataset.pointer='dropped';held=false};
        from.ondragstart=event=>event.dataTransfer.setData('text/plain','Card');
        to.ondragover=event=>event.preventDefault();
        to.ondrop=event=>{event.preventDefault();if(event.isTrusted)document.body.dataset.html=event.dataTransfer.getData('text/plain')};
        </script>`)
      const other = await browser.newPage()
      await other.setContent('<p>Unrelated tab</p>')
      const cdp = await page.context().newCDPSession(page)
      const frame = await cdp.send('Page.getFrameTree')
      const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frame.frameTree.frame.id, worldName: 'Hydra Agent' })
      const evaluate = async expression => (await cdp.send('Runtime.evaluate', { expression, contextId, returnByValue: true })).result.value
      await evaluate(`${snapshot}({method:'snapshot',document:1})`)
      const resolve = command => evaluate(`${source}(${JSON.stringify(command)})`)
      const points = await resolve({ phase: 'prepare', document: 1, startIndex: 160, endIndex: 161 })
      assert.equal(points.success, true)
      let data
      cdp.on('Input.dragIntercepted', event => { data = event.data })
      await cdp.send('Input.setInterceptDrags', { enabled: true })
      let position = points.start
      try {
        await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...points.start })
        await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...points.start, button: 'left', buttons: 1, clickCount: 1 })
        for (let step = 1; step <= 12; step++) {
          assert.equal((await resolve({ phase: 'validate', document: 1 })).success, true)
          position = { x: points.start.x + (points.end.x-points.start.x)*step/12, y: points.start.y }
          await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', ...position, button: 'left', buttons: 1 })
          if (data) break
        }
        if (data) {
          assert.equal((data.files ?? []).length, 0)
          position = points.end
          for (const type of ['dragEnter', 'dragOver', 'drop']) {
            assert.equal((await resolve({ phase: 'validate', document: 1 })).success, true)
            await cdp.send('Input.dispatchDragEvent', { type, ...position, data })
          }
        }
      } finally {
        await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...position, button: 'left', buttons: 0, clickCount: 1 })
        await cdp.send('Input.setInterceptDrags', { enabled: false })
        await resolve({ phase: 'clear' })
      }
      assert.equal(await page.locator('body').getAttribute(html ? 'data-html' : 'data-pointer'), html ? 'Card' : 'dropped')
      assert.equal(await other.locator('body').textContent(), 'Unrelated tab')
      await other.close()
      await page.close()
    }
    const page = await browser.newPage()
    await page.setContent('<button id="from" style="position:absolute;left:10px;top:20px;width:100px;height:40px">Card</button><button id="to" style="position:absolute;left:210px;top:20px;width:100px;height:40px">Target</button>')
    const cdp = await page.context().newCDPSession(page)
    const frame = await cdp.send('Page.getFrameTree')
    const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frame.frameTree.frame.id, worldName: 'Hydra Agent' })
    const evaluate = async expression => (await cdp.send('Runtime.evaluate', { expression, contextId, returnByValue: true })).result.value
    await evaluate(`${snapshot}({method:'snapshot',document:1})`)
    await evaluate(`${source}({phase:'prepare',document:1,startIndex:160,endIndex:161})`)
    await cdp.send('Input.setInterceptDrags', { enabled: true })
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 60, y: 40 })
    await cdp.send('Input.dispatchMouseEvent', { type: 'mousePressed', x: 60, y: 40, button: 'left', buttons: 1, clickCount: 1 })
    await page.evaluate(() => { const target = document.getElementById('to'); target.replaceWith(target.cloneNode(true)) })
    assert.equal((await evaluate(`${source}({phase:'validate',document:1})`)).success, false)
    await cdp.send('Input.cancelDragging')
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseReleased', x: 60, y: 40, button: 'left', buttons: 0, clickCount: 1 })
    await cdp.send('Input.setInterceptDrags', { enabled: false })
    await evaluate(`${source}({phase:'clear'})`)
    await page.locator('#to').evaluate(node => { node.onpointermove = event => { node.dataset.buttons = String(event.buttons) } })
    await cdp.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 260, y: 40 })
    assert.equal(await page.locator('#to').getAttribute('data-buttons'), '0')
    await page.close()
  } finally { await browser.close() }
})
