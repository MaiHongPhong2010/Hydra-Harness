import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { readFile } from 'node:fs/promises'
import { setTimeout as delay } from 'node:timers/promises'

const golden = JSON.parse(await readFile(new URL('./browser-native-scroll.expected.json', import.meta.url), 'utf8'))

export function nativeScrollFixture({ negative = false } = {}) {
  const turns = new Map()
  const verified = []
  const receipts = []
  let firstIndex
  let staleIndex
  let failure
  let finished = false
  let negativeProof
  const json = (response, data) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(data))
  const fresh = async since => {
    for (let attempt = 0; attempt < 100; attempt++) {
      const latest = receipts.at(-1)
      if (latest?.receivedAt > since) return latest.state
      await delay(50)
    }
    throw new Error('The assigned page did not publish a fresh scroll receipt')
  }
  const server = createServer(async (request, response) => {
    response.setHeader('Access-Control-Allow-Origin', '*')
    try {
      const base = 'http://127.0.0.1:' + server.address().port
      const url = new URL(request.url, base)
      let raw = ''
      for await (const chunk of request) raw += chunk.toString()
      const data = raw ? JSON.parse(raw) : undefined
      if (request.method === 'GET' && ['/personal', '/history-personal'].includes(url.pathname)) {
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Personal history fixture</title><p>Personal history fixture</p>')
        return
      }
      if (request.method === 'GET' && /^\/scroll\/(panes|page|rtl)$/u.test(url.pathname)) {
        const layout = url.pathname.slice(8)
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>Agent fixture</title><style>html,body{margin:0;height:100%;overflow:hidden}'
          + 'h1{position:fixed;top:0;left:0;margin:0;font-size:16px}section{display:flex;gap:8px;padding-top:45px}'
          + '.pane{flex:0 0 45vw;height:75vh;overflow:auto;scroll-behavior:smooth}.content{width:2000px;height:2000px}'
          + (layout === 'page' ? 'html,body{height:auto;overflow:visible}body{min-height:2000px;min-width:2000px}' : '')
          + '</style><h1>' + (layout === 'page' ? 'Viewport scroll fixture' : layout === 'rtl' ? 'RTL scroll fixture' : 'Pane scroll fixture') + '</h1>'
          + '<section><div class="pane" id="first"' + (layout === 'rtl' ? ' dir="rtl"' : '') + '><div class="content"><input id="first-control" aria-label="First pane control"></div></div>'
          + '<div class="pane" id="second"><div class="content"><input id="second-control" aria-label="Second pane control"></div></div></section><script>'
          + 'const layout=' + JSON.stringify(layout) + ';'
          + 'const measure=e=>({x:e.scrollLeft,y:e.scrollTop,bottom:e.scrollTop>=e.scrollHeight-e.clientHeight-1,right:e.scrollLeft>=e.scrollWidth-e.clientWidth-1});'
          + 'const sample=()=>fetch("/scroll/receipt",{method:"POST",body:JSON.stringify({layout,first:measure(document.getElementById("first")),second:measure(document.getElementById("second")),page:{x:scrollX,y:scrollY,bottom:scrollY>=document.documentElement.scrollHeight-innerHeight-1},focus:document.activeElement.id})});'
          + 'document.addEventListener("scroll",()=>void sample(),true);document.addEventListener("input",()=>void sample());setInterval(()=>void sample(),100);void sample();</script>')
        return
      }
      if (url.pathname === '/scroll/receipt') {
        assert.ok(['panes', 'page', 'rtl'].includes(data.layout))
        for (const row of [data.first, data.second, data.page]) assert.ok(Number.isFinite(row.x) && Number.isFinite(row.y))
        receipts.push({ receivedAt: Date.now(), state: data })
        if (receipts.length > 100) receipts.shift()
        json(response, {})
        return
      }
      if (url.pathname === '/scroll/verify') {
        assert.ok(golden[data.phase] && Number.isSafeInteger(data.tabId) && data.tabId !== data.personal && Number.isSafeInteger(data.document))
        assert.partialDeepStrictEqual(await fresh(Date.now()), golden[data.phase])
        verified.push(data.phase)
        json(response, {})
        return
      }
      if (url.pathname === '/scroll/finished') { finished = true; json(response, {}); return }
      if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const task = data.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content))
        .findLast(text => negative ? text.includes('Test the integrated Browser.') : /SCROLL [a-z-]+/u.test(text))
      const phase = negative ? 'negative' : /SCROLL ([a-z-]+)/u.exec(task ?? '')?.[1]
      if (toolTurn) assert.ok(task && phase)
      const seq = turns.get(phase) ?? 0
      const step = (tool, args = {}, expect = 'success') => ({ tool, args: typeof args === 'function' ? args : () => args, expect })
      const wait = text => step('browser_wait_for', { text, time: 5 })
      const vertical = (pixels, indexed = false, expect) => step('browser_scroll', () => ({ down: true, pixels, ...(indexed ? { index: firstIndex } : {}) }), expect)
      const horizontal = (pixels, indexed = false, expect) => step('browser_scroll_horizontally', () => ({ right: true, pixels, ...(indexed ? { index: firstIndex } : {}) }), expect)
      const plans = {
        setup: [step('browser_navigate', { url: base + '/scroll/panes' }), wait('Pane scroll fixture'), step('browser_snapshot', {}, 'index')],
        negative: [step('browser_navigate', { url: base + '/scroll/panes' }), wait('Pane scroll fixture'), step('browser_snapshot', {}, 'index'), vertical(90, true, 'negative')],
        fallback: [vertical(40)],
        scoped: [vertical(90, true), horizontal(70, true)],
        focused: [step('browser_type', { target: '#second-control', text: 'Retain focus' }), vertical(80), horizontal(60)],
        edges: [vertical(8000, true), vertical(20, true, 'bottom'), horizontal(8000, true), horizontal(20, true, 'right')],
        page: [step('browser_navigate', { url: base + '/scroll/page' }), wait('Viewport scroll fixture'), step('browser_type', { target: '#first-control', text: 'Viewport focus' }), vertical(90), horizontal(70)],
        'page-edge': [vertical(8000), vertical(20, false, 'bottom')],
        rtl: [step('browser_navigate', { url: base + '/scroll/rtl' }), wait('RTL scroll fixture'), step('browser_snapshot', {}, 'index'),
          step('browser_scroll_horizontally', () => ({ right: false, pixels: 90, index: firstIndex })), horizontal(45, true)],
        stale: [step('browser_navigate', { url: base + '/scroll/rtl?fresh' }), wait('RTL scroll fixture'), step('browser_scroll', { down: true, pixels: 90, index: staleIndex }, 'stale')],
        paused: [vertical(30, false, 'paused')],
      }
      const plan = plans[phase]
      if (toolTurn && seq > 0) {
        const previous = plan[seq - 1]
        const result = data.messages.findLast(message => message.role === 'tool')?.content
        assert.equal(typeof result, 'string')
        const report = result.split('\n')[0]
        if (previous.expect === 'negative') {
          const actual = await fresh(Date.now())
          assert.equal(report, 'Scrolled')
          assert.ok(Number.isSafeInteger(previous.args().index))
          assert.equal(actual.first.y, 0)
          assert.equal(actual.page.y, 0)
          negativeProof = { report, index: previous.args().index, actual }
          throw new Error('Native nested-scroll negative control confirmed an unchanged pane after Scrolled')
        }
        if (previous.expect === 'index') {
          const found = /\[(\d+)\]<input> First pane control/u.exec(result)
          assert.ok(found, result)
          firstIndex = Number(found[1])
          if (phase === 'rtl') staleIndex = firstIndex
        } else if (previous.expect === 'bottom' || previous.expect === 'right') assert.match(report, new RegExp('Already at the ' + previous.expect + ' edge'))
        else if (previous.expect === 'stale') assert.match(report, /Observe the page again/u)
        else if (previous.expect === 'paused') assert.match(report, /took over/u)
        else assert.match(report, /^(Navigated|Entered text|Wait completed|Scrolled (page|container) by )/u, phase + ' ' + previous.tool + ' ' + JSON.stringify(previous.args()))
      }
      const action = toolTurn ? plan[seq] : undefined
      if (action) assert.ok(data.tools.some(tool => tool.function?.name === action.tool), action.tool)
      if (toolTurn) turns.set(phase, seq + 1)
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'scroll-fixture', model: data.model,
        object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n')
      if (action) {
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'scroll-' + phase + '-' + seq, type: 'function', function: { name: action.tool, arguments: JSON.stringify(action.args()) } }] }, null)
        send({}, 'tool_calls')
      } else {
        send({ role: 'assistant', content: toolTurn ? 'Scroll ' + phase + ' complete' : 'Scroll fixture' }, null)
        send({}, 'stop')
      }
      response.end('data: [DONE]\n\n')
    } catch (error) {
      if (!failure) console.error('Scroll fixture failed', error)
      failure ??= error
      response.writeHead(500).end(String(error))
    }
  })
  return {
    server,
    check() {
      if (failure) throw failure
      assert.equal(finished, true)
      assert.deepEqual(verified, Object.keys(golden))
    },
    checkNegative() {
      assert.ok(negativeProof && failure?.message.includes('negative control confirmed'))
      return negativeProof
    },
    close() { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)) },
  }
}
