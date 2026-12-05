import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { test } from 'node:test'
import { JSDOM } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_coordinates.js', import.meta.url), 'utf8')

test('coordinate validation retains viewport, node, disabled and upload restrictions', () => {
  const dom = new JSDOM('<canvas></canvas><label for="file">File</label><input id="file" type="file"><iframe></iframe>', { runScripts: 'outside-only' })
  try {
    const { window } = dom
    const validate = window.eval(source)
    window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 0, top: 0, right: 100, bottom: 100, width: 100, height: 100 })
    let hit = window.document.querySelector('canvas')
    window.document.elementFromPoint = () => hit
    const check = (element = hit, point = { x: 20.5, y: 30.25 }) => validate.call(element, point).success
    assert.equal(check(), true)
    for (const point of [{ x: -1, y: 0 }, { x: Infinity, y: 0 }, { x: 0, y: NaN }, { x: window.innerWidth, y: 0 }, { x: 0, y: window.innerHeight }]) {
      assert.equal(check(hit, point), false)
    }
    for (const selector of ['label', 'input', 'iframe']) {
      hit = window.document.querySelector(selector)
      assert.equal(check(), false)
    }
    hit = window.document.querySelector('canvas')
    hit.setAttribute('aria-disabled', 'true')
    assert.equal(check(), false)
    hit.removeAttribute('aria-disabled')
    const original = hit
    original.replaceWith(original.cloneNode())
    assert.equal(check(original), false)
    hit = window.document.querySelector('canvas')
    window.document.elementFromPoint = () => window.document.body
    assert.equal(check(), false)
    const child = window.document.createElement('span')
    hit.append(child)
    window.document.elementFromPoint = () => child
    assert.equal(check(), false)
  } finally { dom.window.close() }
})

test('headless Chromium sends trusted coordinate clicks to one background document and rejects changed or sensitive hits', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  try {
    const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
    await page.setContent('<style>canvas{position:absolute;left:20px;top:30px;width:160px;height:100px}#file{position:absolute;left:250px;top:30px}label{position:absolute;left:250px;top:80px}iframe{position:absolute;left:450px;top:30px;width:150px;height:100px}#shadow{position:absolute;left:20px;top:200px;width:160px;height:60px}</style>'
      + '<canvas id="target"></canvas><input type="file" id="file"><label for="file">Choose file</label><iframe srcdoc="<button>Child control</button>"></iframe><div id="shadow"></div>'
      + '<script>window.events=[];for(const type of ["pointerdown","mousedown","pointerup","mouseup","click","dblclick","auxclick","contextmenu"])document.getElementById("target").addEventListener(type,e=>{e.preventDefault();events.push({type,trusted:e.isTrusted,button:e.button,detail:e.detail})});const root=document.getElementById("shadow").attachShadow({mode:"closed"});root.innerHTML="<input type=file style=width:150px;height:50px>";</script>')
    await page.locator('iframe').contentFrame().getByRole('button').waitFor()
    const personal = await browser.newPage({ viewport: { width: 640, height: 480 } })
    await personal.setContent('<p>User-selected personal page</p>')
    await personal.bringToFront()
    const cdp = await page.context().newCDPSession(page)
    const frame = (await cdp.send('Page.getFrameTree')).frameTree.frame.id
    const { executionContextId: contextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frame, worldName: 'Hydra Agent' })
    const hit = ({ x, y }) => cdp.send('DOM.getNodeForLocation', { x, y, includeUserAgentShadowDOM: false })
    const validate = async point => {
      const current = await hit(point)
      assert.equal(current.frameId, frame)
      assert.equal(current.backendNodeId, point.backendNodeId)
      const result = await cdp.send('Runtime.callFunctionOn', {
        objectId: point.objectId, functionDeclaration: source,
        arguments: [{ value: { x: point.x, y: point.y } }], returnByValue: true,
      })
      assert.equal(result.result.value.success, true, JSON.stringify(result))
    }
    const prepare = async (x, y) => {
      const position = { x: Math.floor(x), y: Math.floor(y) }
      const point = { ...position, ...await hit(position) }
      assert.equal(point.frameId, frame)
      const { object } = await cdp.send('DOM.resolveNode', { backendNodeId: point.backendNodeId, executionContextId: contextId })
      point.objectId = object.objectId
      try { await validate(point); return point }
      catch (error) { await cdp.send('Runtime.releaseObject', { objectId: point.objectId }); throw error }
    }
    const click = async (button, count) => {
      const point = await prepare(60.5, 70.25)
      const buttons = { left: 1, right: 2, middle: 4 }[button]
      try {
        for (const [type, held] of [['mouseMoved', 0], ['mousePressed', buttons], ['mouseReleased', 0]]) {
          await validate(point)
          await cdp.send('Input.dispatchMouseEvent', { type, x: point.x, y: point.y, button: type === 'mouseMoved' ? 'none' : button, buttons: held, clickCount: count })
        }
      } finally { await cdp.send('Runtime.releaseObject', { objectId: point.objectId }) }
    }
    await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true })
    try {
      for (const [button, count] of [['left', 1], ['left', 2], ['left', 3], ['middle', 1], ['right', 1]]) await click(button, count)
      const events = await page.evaluate(() => window.events)
      assert.equal(events.every(event => event.trusted), true)
      assert.deepEqual(events.filter(event => event.type === 'click').map(event => event.detail), [1, 2, 3])
      assert.ok(events.some(event => event.type === 'dblclick' && event.detail === 2))
      assert.ok(events.some(event => event.type === 'auxclick' && event.button === 1))
      assert.ok(events.some(event => event.type === 'contextmenu' && event.button === 2))
      for (const [x, y] of [[260, 40], [260, 90], [470, 60], [40, 220], [800, 0]]) await assert.rejects(prepare(x, y))
      const original = await prepare(60, 70)
      await page.locator('canvas').evaluate(node => node.replaceWith(node.cloneNode()))
      await assert.rejects(validate(original))
      await cdp.send('Runtime.releaseObject', { objectId: original.objectId })
      const covered = await prepare(60, 70)
      await page.evaluate(() => { const overlay = document.createElement('div'); overlay.style.cssText = 'position:fixed;inset:0;z-index:10'; document.body.append(overlay) })
      await assert.rejects(validate(covered))
      await cdp.send('Runtime.releaseObject', { objectId: covered.objectId })
      assert.equal(await personal.locator('body').innerText(), 'User-selected personal page')
      assert.deepEqual(personal.viewportSize(), { width: 640, height: 480 })
      assert.equal(await personal.evaluate(() => document.hasFocus()), true)
    } finally { await cdp.send('Emulation.setFocusEmulationEnabled', { enabled: false }) }
  } finally { await browser.close() }
})
