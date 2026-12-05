// Exact keyless console diagnostics through the packaged tool renderer and real native tab ids.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'

export const consoleGolden = JSON.parse(readFileSync(new URL('./browser-native-console.expected.json', import.meta.url), 'utf8'))

export function assertConsoleDiagnostic(text, expected, tab, url) {
  const marker = '\nTab ['
  const end = text.indexOf(marker)
  assert.notEqual(end, -1, 'Diagnostic must carry captured tab metadata')
  assert.equal(text.slice(0, end), expected.message)
  assert.ok(text.slice(end).startsWith(`\nTab [${tab}] ${url}\nMetadata captured at: `), text)
  assert.doesNotMatch(text, /Snapshot captured at:|Snapshot tab:|Interactive elements|HYDRA_CONSOLE_FRAME/iu)
}

export function nativeConsoleFixture() {
  const turns = new Map()
  const bindings = {}
  const observed = []
  const receipts = []
  let failure
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const textOf = result => typeof result?.content === 'string' ? result.content
    : result?.content?.filter(block => block.type === 'text').map(block => block.text).join('') ?? ''
  const pageUrl = (base, label) => base + '/console/' + label
  const plans = (base, phase) => {
    const pinned = name => ({ tab_id: bindings[name] })
    const step = (tool, args, extra = {}) => ({ tool, args, ...extra })
    const wait = label => step('browser_wait_for', { text: 'Frame ' + label + ' ready', time: 8, ...pinned(label === 'beta' ? 'beta' : 'alpha') })
    const emit = (name, label) => [step('browser_click', { target: '#emit', ...pinned(name) }),
      step('browser_wait_for', { text: 'Frame ' + label + ' emitted', time: 8, ...pinned(name) })]
    const diagnostic = key => {
      const expected = consoleGolden.find(row => row.key === key)
      return step('browser_console_messages', { level: expected.level, ...pinned(expected.tab) }, { diagnostic: expected })
    }
    if (phase === 'initial') return [
      step('browser_navigate', { url: pageUrl(base, 'alpha') }, { bind: 'alpha' }), wait('alpha'), diagnostic('alpha-empty'),
      ...emit('alpha', 'alpha'), ...['debug', 'info', 'warning', 'error'].map(level => diagnostic('alpha-' + level)),
      step('browser_open_tab', { url: pageUrl(base, 'beta') }, { bind: 'beta' }), wait('beta'), ...emit('beta', 'beta'),
      diagnostic('beta-error'), diagnostic('alpha-background'), step('browser_switch_tab', pinned('alpha')),
    ]
    if (phase === 'paused') return [step('browser_console_messages', { level: 'debug', ...pinned('alpha') }, { paused: true })]
    if (phase === 'resumed') return [
      diagnostic('alpha-resumed-empty'), ...emit('alpha', 'alpha'), diagnostic('alpha-before-navigation'), step('browser_navigate', { url: pageUrl(base, 'alpha-new'), ...pinned('alpha') }),
      wait('alpha-new'), diagnostic('alpha-new-empty'), diagnostic('beta-preserved'),
      ...emit('alpha', 'alpha-new'), diagnostic('alpha-new-debug'), diagnostic('alpha-new-error'),
    ]
    return [step('browser_history_search', { query: 'Personal history fixture' }, { history: phase })]
  }
  const server = createServer(async (request, response) => {
    try {
      const base = 'http://127.0.0.1:' + server.address().port
      const url = new URL(request.url, base)
      if (request.method === 'GET' && url.pathname === '/history-personal') {
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Personal history fixture</title><p>Personal visit</p>')
        return
      }
      const label = url.pathname.slice('/console/'.length)
      if (request.method === 'GET' && ['alpha', 'alpha-new', 'beta'].includes(label)) {
        const tag = label.toUpperCase().replaceAll('-', '_')
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>' + (label === 'beta' ? 'Console beta fixture' : 'Agent fixture') + '</title>'
          + '<link rel="icon" href="data:,"><button id="emit">Emit console ' + label + '</button><output id="frame">Waiting for frame</output>'
          + '<script>addEventListener("message",event=>{if(event.origin===location.origin&&event.data.source===' + JSON.stringify(label)
          + ')document.getElementById("frame").textContent="Frame "+event.data.source+" "+event.data.event});'
          + 'document.getElementById("emit").onclick=()=>{document.getElementById("frame").textContent="Frame "+'+JSON.stringify(label)+'+" pending";'
          + ['debug', 'info', 'log', 'warn', 'error'].map((level, index) => 'console.' + level + '(' + JSON.stringify('HYDRA_CONSOLE_' + tag + '_' + ['DEBUG','INFO','LOG','WARNING','ERROR'][index]) + ');').join('')
          + 'void fetch("/console/receipt",{method:"POST",body:JSON.stringify({source:' + JSON.stringify(label) + ',event:"top"})});'
          + 'document.getElementById("child").contentWindow.postMessage("emit",location.origin)};</script>'
          + '<iframe id="child" src="/console-frame?source=' + label + '"></iframe>')
        return
      }
      if (request.method === 'GET' && url.pathname === '/console-frame') {
        const source = url.searchParams.get('source')
        assert.ok(['alpha', 'alpha-new', 'beta'].includes(source))
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end('<!doctype html><script>'
          + 'const source=' + JSON.stringify(source) + ';'
          + 'parent.postMessage({source,event:"ready"},location.origin);'
          + 'addEventListener("message",event=>{if(event.origin!==location.origin||event.data!=="emit")return;'
          + 'console.error("HYDRA_CONSOLE_FRAME_"+source);'
          + 'void fetch("/console/receipt",{method:"POST",body:JSON.stringify({source,event:"frame"})});'
          + 'parent.postMessage({source,event:"emitted"},location.origin)});</script>')
        return
      }
      if (request.method === 'GET' && url.pathname === '/favicon.ico') { response.writeHead(204).end(); return }
      let raw = ''
      for await (const chunk of request) raw += chunk.toString()
      const body = raw ? JSON.parse(raw) : undefined
      if (request.method === 'POST' && url.pathname === '/console/receipt') {
        assert.ok(['alpha', 'alpha-new', 'beta'].includes(body.source) && ['top', 'frame'].includes(body.event))
        receipts.push(body)
        json(response, {})
        return
      }
      if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = body.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content))
        .findLast(content => /Test the integrated Browser|while I have control|after I return control|Find the personal history|Try that Browser history/u.test(content)) ?? ''
      const phase = goal.includes('while I have control') ? 'paused' : goal.includes('after I return control') ? 'resumed'
        : goal.includes('Find the personal history') ? 'history-approved' : goal.includes('Try that Browser history') ? 'history-blocked' : 'initial'
      const seq = turns.get(phase) ?? 0
      const plan = plans(base, phase)
      if (toolTurn && seq > 0) {
        const previous = plan[seq - 1]
        assert.ok(previous, 'Unexpected extra model request')
        const text = textOf(body.messages.findLast(message => message.role === 'tool'))
        if (previous.bind) {
          const id = /Snapshot tab: \[(\d+)\]/u.exec(text)
          assert.ok(id, text)
          bindings[previous.bind] = Number(id[1])
          if (previous.bind === 'beta') assert.notEqual(bindings.alpha, bindings.beta)
        } else if (previous.diagnostic) {
          const expected = previous.diagnostic
          assertConsoleDiagnostic(text, expected, bindings[expected.tab], pageUrl(base, expected.label))
          observed.push(expected.key)
        } else if (previous.paused) assert.match(text, /The user took over this Browser/u)
        else if (previous.history === 'history-approved') assert.match(text, /Personal history fixture/u)
        else if (previous.history === 'history-blocked') assert.match(text, /browser history access is blocked/u)
        else assert.doesNotMatch(text, /Action failed:|embedded browser exited|operation is unavailable/iu)
      }
      const action = toolTurn ? plans(base, phase)[seq] : undefined
      if (toolTurn) turns.set(phase, seq + 1)
      if (action) assert.ok(body.tools.some(tool => tool.function?.name === action.tool), action.tool)
      const milestones = { initial:'Hydra agent fixture finished', paused:'Hydra agent paused', resumed:'Hydra agent resumed',
        'history-approved':'Hydra history approved', 'history-blocked':'Hydra history blocked' }
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      const delta = action ? { role:'assistant', tool_calls:[{index:0,id:'console-' + phase + '-' + seq,type:'function',
        function:{name:action.tool,arguments:JSON.stringify(action.args)}}] } : { role:'assistant',content:toolTurn ? milestones[phase] : 'Console fixture' }
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({id:'native-console',model:body.model,
        object:'chat.completion.chunk',created:0,choices:[{index:0,delta,finish_reason}]}) + '\n\n')
      send(delta, null); send({}, action ? 'tool_calls' : 'stop'); response.end('data: [DONE]\n\n')
    } catch (error) {
      failure ??= error
      if (!response.headersSent) response.writeHead(500)
      response.end(String(error))
    }
  })
  return { server, check() {
    if (failure) throw failure
    assert.deepEqual(observed, consoleGolden.map(row => row.key))
    assert.deepEqual(Object.fromEntries(turns), {initial:17,paused:2,resumed:13,'history-approved':2,'history-blocked':2})
    assert.deepEqual(receipts.map(row => row.source + ':' + row.event).sort(),
      ['alpha:top','alpha:frame','alpha:top','alpha:frame','beta:top','beta:frame','alpha-new:top','alpha-new:frame'].sort())
  }, close() { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)) } }
}
