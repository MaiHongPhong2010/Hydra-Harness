import assert from 'node:assert/strict'
import { once } from 'node:events'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { test } from 'node:test'
import { JSDOM, requestInterceptor } from 'jsdom'

const source = await readFile(new URL('../src/browser_agent_find.js', import.meta.url), 'utf8')
const pageSource = await readFile(new URL('../src/browser_agent_page.js', import.meta.url), 'utf8')
const owner = await readFile(new URL('../src/browser_agent_frame_owner.js', import.meta.url), 'utf8')
const framePointer = await readFile(new URL('../src/browser_agent_frame_pointer.js', import.meta.url), 'utf8')

function fixture(html, document = 1) {
  const dom = new JSDOM(html, { url: 'https://example.test/first', runScripts: 'outside-only' })
  const { window } = dom
  window.HTMLElement.prototype.getBoundingClientRect = () => ({ left: 10, top: 20, right: 110, bottom: 50, width: 100, height: 30 })
  window.document.elementFromPoint = () => window.document.querySelector('button')
  window.HTMLElement.prototype.scrollIntoView = () => {}
  const find = window.eval(source)
  const perform = window.eval(pageSource)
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

async function frameFixture() {
  const pages = requestInterceptor(request => {
      const { pathname } = new URL(request.url)
      const content = {
        '/form': '<h2>Order details</h2><label>Email order<input id="email" value="child-secret">'
          + '<span style="display:none">Order label secret</span></label>'
          + '<label>Order note<textarea>child-note-secret</textarea></label>'
          + '<label>Delivery order<select><option>Pickup</option><option>Parcel</option></select></label>'
          + '<input type="password" aria-label="Order password" value="child-password-secret">'
          + '<iframe src="/nested"></iframe>',
        '/second': '<input aria-label="Second order">',
        '/nested': '<button>Prepare nested order</button>',
      }[pathname] ?? `<input aria-label="Order ${pathname.slice(1)} marker">`
      return new Response(content, { headers: { 'content-type': 'text/html' } })
  })
  const dom = new JSDOM('<input aria-label="Email order" value="main"><iframe id="form" src="/form"></iframe>'
    + '<iframe id="second" src="/second"></iframe><iframe src="https://other.test/foreign"></iframe>'
    + '<iframe hidden src="/hidden"></iframe><iframe sandbox src="/sandbox"></iframe>', {
    url: 'https://example.test/start', runScripts: 'outside-only', resources: { interceptors: [pages] },
  })
  const { window } = dom
  await new Promise(resolve => window.addEventListener('load', resolve, { once: true }))
  const nodes = [...window.document.querySelectorAll('iframe')]
  const nested = nodes[0].contentDocument.querySelector('iframe')
  for (const view of [window, ...nodes.map(frame => frame.contentWindow), nested.contentWindow]) {
    view.HTMLElement.prototype.getBoundingClientRect = () => ({ width: 100, height: 30 })
  }
  const find = window.eval(source)
  const frameOwner = window.eval(owner)
  const perform = window.eval(pageSource)
  return {
    dom, window, form: nodes[0].contentDocument, second: nodes[1].contentDocument,
    run: command => perform({ document: 1, controlRevision: 3, ...command, find, frameOwner }),
  }
}

const scopedRef = (found, label) => found.message.split('\n')
  .find(line => line.startsWith('[ref=') && line.includes('(iframe)') && line.includes(label))
  ?.match(/^\[ref=(e\d+i\d+)\]/u)?.[1]

test('find shows accessible same-origin iframe text and control refs without form values', async () => {
  const { dom, window, form, run } = await frameFixture()
  try {
    const found = run({ method: 'find_element', text: 'order' })
    assert.match(found.message, /<h2> \(iframe\) Order details/u)
    assert.ok(scopedRef(found, 'Prepare nested order'))
    for (const marker of ['foreign', 'hidden', 'sandbox', 'secret', 'Order password', 'Pickup']) {
      assert.ok(!found.message.includes(marker), marker)
    }
    const email = scopedRef(found, 'Email order')
    const select = scopedRef(found, 'Delivery order')
    assert.ok(email && select)
    assert.match(run({ method: 'click_element', target: email }).message, /Iframe find refs support/u)
    const events = []
    form.querySelector('#email').addEventListener('input', event => events.push(event.target.value))
    assert.equal(run({ method: 'input_text', target: email, text: 'frame data' }).success, true)
    assert.equal(window.document.querySelector('input').value, 'main')
    assert.deepEqual(events, ['frame data'])
    assert.equal(run({ method: 'select_option', target: select, text: 'Parcel' }).success, true)
    assert.equal(form.querySelector('select').value, 'Parcel')
  } finally { dom.window.close() }
})

test('iframe refs reject stale fields, changed control revisions, and focus mutations before writing', async () => {
  const { dom, form, second, run } = await frameFixture()
  try {
    const find = () => run({ method: 'find_element', query: 'order' })
    const type = (target, extra) => run({ method: 'input_text', target, text: 'replacement text', ...extra })
    const found = find()
    const email = scopedRef(found, 'Email order')
    const other = scopedRef(found, 'Second order')
    assert.ok(email && other)
    assert.equal(type(email, { controlRevision: 4 }).success, false)
    const old = form.querySelector('#email')
    const replacement = old.cloneNode(true)
    old.replaceWith(replacement)
    assert.equal(type(email).success, false)
    assert.equal(replacement.value, 'child-secret')
    assert.equal(type(other).success, true)
    assert.equal(second.querySelector('input').value, 'replacement text')
    const next = scopedRef(find(), 'Email order')
    replacement.addEventListener('focus', () => replacement.setAttribute('aria-label', 'Changed field'), { once: true })
    assert.equal(type(next).success, false)
    assert.equal(type(next).success, false, 'Reading pending mutations cannot make a stale ref valid again')
    assert.equal(replacement.value, 'child-secret')
    const fresh = scopedRef(run({ method: 'find_element', text: 'Changed field' }), 'Changed field')
    assert.equal(type(fresh).success, true)
    assert.equal(replacement.value, 'replacement text')
  } finally { dom.window.close() }
})

test('Chromium resolves a scoped ref from its isolated world and rejects it after same-document iframe navigation', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async t => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  const server = createServer((request, response) => {
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
    response.end(request.url === '/' ? '<input aria-label="Request" value="main"><iframe src="/frame"></iframe>'
      : '<input aria-label="Request" value="child">')
  })
  t.after(async () => {
    await browser.close()
    server.closeAllConnections()
    if (server.listening) await new Promise(resolve => server.close(resolve))
  })
  const page = await browser.newPage()
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  await page.goto('http://127.0.0.1:' + server.address().port)
  const cdp = await page.context().newCDPSession(page)
  const { frameTree } = await cdp.send('Page.getFrameTree')
  const { executionContextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frameTree.frame.id, worldName: 'Hydra Agent' })
  const run = async args => {
    const expression = `${pageSource}(Object.assign(${JSON.stringify({ document: 1, controlRevision: 4, ...args })}, {
      find: ${source}, frameOwner: ${owner}
    }))`
    const result = await cdp.send('Runtime.evaluate', { expression, contextId: executionContextId, returnByValue: true })
    assert.equal(result.exceptionDetails, undefined)
    return result.result.value
  }
  const found = await run({ method: 'find_element', text: 'Request' })
  assert.equal(found.message, 'Document and same-origin iframes 1: 2 matching nodes.\n'
    + '[ref=e1f1]<input> Request\n[ref=e1i2]<input> (iframe) Request\n'
    + 'Use observed refs as targets. Find again after the page changes.'
    + ' Use iframe refs for click, hover or supported form actions. Other iframe matches are read-only.')
  const target = scopedRef(found, 'Request')
  const child = page.frameLocator('iframe').locator('input')
  await child.evaluate(() => history.pushState({}, '', '#other'))
  assert.equal((await run({ method: 'input_text', target, text: 'stale' })).success, false)
  assert.equal(await child.inputValue(), 'child')
  const fresh = scopedRef(await run({ method: 'find_element', text: 'Request' }), 'Request')
  assert.equal((await run({ method: 'input_text', target: fresh, text: 'fresh' })).success, true)
  assert.equal(await child.inputValue(), 'fresh')
  assert.equal(await page.locator('input').inputValue(), 'main')
})

test('Chromium hits the exact control through transformed nested frames and rejects an ancestor change', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async t => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  const pages = {
    '/': '<style>body{height:1500px}iframe{margin-top:530px;width:410px;height:220px;transform:rotate(7deg) scale(.9);border:9px solid}</style>'
      + '<button id="main">Open</button><iframe src="/outer"></iframe>',
    '/outer': '<style>iframe{margin:24px;width:190px;height:140px;border:11px solid}</style><iframe src="/inner"></iframe>',
    '/inner': '<button id="target" style="margin:20px;padding:0"><span>Open</span></button><output></output>'
      + '<script>document.querySelector("#target").onclick=e=>document.querySelector("output").textContent=String(e.isTrusted)</script>',
  }
  const server = createServer((request, response) =>
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(pages[request.url] ?? ''))
  t.after(async () => {
    await browser.close()
    server.closeAllConnections()
    if (server.listening) await new Promise(resolve => server.close(resolve))
  })
  const page = await browser.newPage({ viewport: { width: 800, height: 650 } })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  await page.goto('http://127.0.0.1:' + server.address().port)
  const cdp = await page.context().newCDPSession(page)
  const { frameTree } = await cdp.send('Page.getFrameTree')
  const { executionContextId } = await cdp.send('Page.createIsolatedWorld', { frameId: frameTree.frame.id, worldName: 'Hydra Agent' })
  const evaluateFind = (args, returnByValue) => cdp.send('Runtime.evaluate', { contextId: executionContextId, returnByValue,
    expression: `${source}(Object.assign(${JSON.stringify({ document: 1, controlRevision: 4, ...args })}, { frameOwner: ${owner} }))` })
  const found = await evaluateFind({ method: 'find_element', text: 'Open' }, true)
  const target = scopedRef(found.result.value, 'Open')
  assert.ok(target)
  const { result: ref } = await evaluateFind({ method: 'resolve_frame_find', target }, false)
  const { result: node } = await cdp.send('Runtime.callFunctionOn', {
    objectId: ref.objectId, functionDeclaration: 'function () { return this.element }',
  })
  await cdp.send('DOM.scrollIntoViewIfNeeded', { objectId: node.objectId })
  const { quads: [quad] } = await cdp.send('DOM.getContentQuads', { objectId: node.objectId })
  const center = offset => Math.floor(quad.filter((_, index) => index % 2 === offset).reduce((sum, value) => sum + value, 0) / 4)
  const x = center(0), y = center(1)
  const validate = async () => {
    const { backendNodeId } = await cdp.send('DOM.getNodeForLocation', { x, y })
    const { object } = await cdp.send('DOM.resolveNode', { backendNodeId, executionContextId })
    const { result } = await cdp.send('Runtime.callFunctionOn', { objectId: ref.objectId, returnByValue: true,
      functionDeclaration: framePointer, arguments: [{ objectId: object.objectId }] })
    return result.value
  }
  assert.equal(await validate(), null)
  for (const type of ['mousePressed', 'mouseReleased']) {
    await cdp.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 })
  }
  const outer = page.frameLocator('iframe')
  assert.equal(await outer.frameLocator('iframe').locator('output').textContent(), 'true')
  await outer.locator('iframe').evaluate(node => node.replaceWith(node.cloneNode()))
  assert.match((await evaluateFind({ method: 'resolve_frame_find', target }, true)).result.type, /undefined/u)
})
