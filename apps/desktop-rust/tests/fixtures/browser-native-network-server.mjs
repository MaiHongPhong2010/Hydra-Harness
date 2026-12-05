import assert from 'node:assert/strict'
import { createServer } from 'node:http'

export const NETWORK_PHASES = ['setup', 'collect', 'list', 'filtered', 'headers', 'request', 'response',
  'bodyrequest', 'bodyresponse', 'navigate', 'stale', 'collectnew', 'listnew', 'paused', 'resumed', 'collectreturned', 'listreturned']
export const NETWORK_LIFECYCLE_PHASES = ['pendingcancel', 'aftercancel', 'pendingtakeover', 'aftertakeover',
  'collectafterhold', 'listafterhold', 'pendingreplace', 'afterreplace', 'collectafterreplace', 'listafterreplace', 'headersafterreplace']
export const NETWORK_SESSION_PHASES = ['pendingsession', 'aftersession']
const PRIVATE = ['fixture-private-authorization', 'fixture-private-query', 'fixture-private-request-body', 'fixture-private-response-header']
const FORBIDDEN = [...PRIVATE, 'frame-api', 'foreign-api', 'personal-api', 'set-cookie', 'authorization', 'www-authenticate', 'x-fixture-private']

export function networkFixture({ lifecycle = false, sessionCancel = false, transportSecret, observeAbort } = {}) {
  assert.equal(lifecycle && sessionCancel, false)
  if (lifecycle || sessionCancel) assert.match(transportSecret, /^[a-f0-9]{64}$/u)
  if (sessionCancel) assert.equal(typeof observeAbort, 'function')
  const phases = [...NETWORK_PHASES, ...lifecycle ? NETWORK_LIFECYCLE_PHASES : sessionCancel ? NETWORK_SESSION_PHASES : []]
  const counts = Object.fromEntries(phases.map(phase => [phase, phase === 'pendingsession' ? 1 : ['setup', 'navigate'].includes(phase) ? 3 : phase.startsWith('collect') ? 4 : 2]))
  const turns = new Map(), toolResults = new Map(), issued = new Map(), indexes = new Map(), verified = []
  const receipts = { main: 0, frame: 0, foreign: 0, personal: 0 }
  const pageSteps = [], pageInput = [], diagnosticStates = new Map(), diagnosticPhases = new Set()
  let binding, failure, finished = false
  let barrier, held, holdTimer, transportCommand, armedReply, armTimer
  let sessionProof, sessionCancelAccepted = false
  const interventions = [], transportReports = []
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const address = server => 'http://127.0.0.1:' + server.address().port
  const clean = text => { for (const value of FORBIDDEN) assert.equal(text.toLowerCase().includes(value), false, 'A private or foreign field reached the model: ' + value) }
  const foreign = createServer((request, response) => {
    try {
      assert.equal(new URL(request.url, address(foreign)).pathname, '/network/foreign-api')
      receipts.foreign++
      response.writeHead(200, { 'content-type': 'text/plain', 'access-control-allow-origin': '*' }).end('Foreign fixture response')
    } catch (error) { failure ??= error; response.writeHead(500).end(String(error)) }
  })
  const server = createServer(async (request, response) => {
    try {
      const base = address(server), url = new URL(request.url, base), path = url.pathname
      response.setHeader('access-control-allow-origin', '*')
      if (request.method === 'OPTIONS') {
        response.setHeader('access-control-allow-headers', 'content-type')
        response.setHeader('access-control-allow-methods', 'GET, POST')
        response.writeHead(204).end(); return
      }
      if (request.method === 'GET' && path === '/network/read-barrier') {
        assert.equal(lifecycle || sessionCancel, true)
        if (!barrier) { response.writeHead(200).end(); return }
        assert.equal(held, undefined, 'Only one native Network read may be held')
        held = response
        holdTimer = setTimeout(() => {
          failure ??= new Error('Network read barrier expired before its owned intervention completed')
          held?.writeHead(504).end(); held = undefined
        }, 10_000)
        return
      }
      if (request.method === 'GET' && path === '/network/personal') {
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Personal network fixture</title><p>Personal network page</p><script>fetch("/network/personal-api").then(r=>r.text()).then(()=>document.body.dataset.ready="true")</script>')
        return
      }
      if (request.method === 'GET' && path === '/network/agent') {
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>Agent network fixture</title><h1>Network ready</h1><button id="fetch">Fetch network fixture</button><output id="state">Waiting for fetch</output><iframe title="Network child frame"></iframe><script>'
          + 'const reportInput=(event,target,trusted,x,y)=>{const b=document.getElementById("fetch").getBoundingClientRect();void fetch("/network/page-input",{method:"POST",body:JSON.stringify({document:location.search,event,target,trusted,x,y,focus:document.hasFocus(),visibility:document.visibilityState,ready:document.readyState,rect:{x:b.x,y:b.y,width:b.width,height:b.height}})})};'
          + 'for(const name of ["pointermove","pointerdown","mousedown","pointerup","mouseup","click"])document.addEventListener(name,e=>reportInput(name,e.target.id||e.target.nodeName,e.isTrusted,e.clientX,e.clientY),true);'
          + 'for(const name of ["DOMContentLoaded","load","pageshow"])addEventListener(name,()=>reportInput(name,"lifecycle",false,null,null));'
          + 'let run=0;document.getElementById("fetch").onclick=async()=>{const n=++run,frame=document.querySelector("iframe");const mark=step=>void fetch("/network/page-step",{method:"POST",body:JSON.stringify({document:location.search,run:n,step})});mark("start");document.getElementById("state").textContent="Network fetching";'
          + 'const child=new Promise(resolve=>{const receive=e=>{if(e.source===frame.contentWindow&&e.origin===location.origin&&e.data?.networkFixtureFrame===n){removeEventListener("message",receive);mark("frame");resolve()}};addEventListener("message",receive)});'
          + 'frame.src="/network/frame?run="+n;try{await Promise.all([child,fetch("/network/api?private=' + PRIVATE[1] + '",{method:"POST",headers:{Accept:"application/json","Content-Type":"text/plain",Authorization:"' + PRIVATE[0] + '","X-Fixture-Private":"' + PRIVATE[0] + '"},body:"' + PRIVATE[2] + '"}).then(r=>r.text()).then(()=>mark("main")),'
          + 'fetch(' + JSON.stringify(address(foreign) + '/network/foreign-api') + ').then(r=>r.text()).then(()=>mark("foreign"))]);mark("done");document.getElementById("state").textContent="Network settled "+n}catch{mark("error");document.getElementById("state").textContent="Network fixture request failed"}};</script>')
        return
      }
      if (request.method === 'GET' && path === '/network/frame') {
        const run = Number(url.searchParams.get('run'))
        assert.ok(Number.isSafeInteger(run) && run > 0)
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><p>Child network page</p><script>fetch("/network/frame-api").then(r=>r.text()).then(()=>parent.postMessage({networkFixtureFrame:' + run + '},location.origin))</script>')
        return
      }
      if (request.method === 'GET' && ['/network/frame-api', '/network/personal-api'].includes(path)) {
        receipts[path === '/network/frame-api' ? 'frame' : 'personal']++
        json(response, { fixture: true }); return
      }
      let raw = ''
      for await (const chunk of request) { raw += chunk.toString(); assert.ok(raw.length <= 1024 * 1024) }
      if (path === '/network/api') {
        assert.equal(request.method, 'POST')
        assert.equal(request.headers.authorization, PRIVATE[0]); assert.equal(request.headers['x-fixture-private'], PRIVATE[0])
        assert.equal(url.searchParams.get('private'), PRIVATE[1]); assert.equal(raw, PRIVATE[2])
        receipts.main++
        response.writeHead(200, { 'content-type': 'application/json', 'cache-control': 'no-store',
          'set-cookie': 'fixture-network=' + PRIVATE[3] + '; Max-Age=0; SameSite=Strict', 'www-authenticate': PRIVATE[3], 'x-fixture-private': PRIVATE[3] }).end('{"public":true}')
        return
      }
      const data = raw ? JSON.parse(raw) : undefined
      if (path === '/network/lifecycle') {
        assert.equal(lifecycle || sessionCancel, true)
        assert.ok((sessionCancel ? ['session'] : ['cancel', 'takeover', 'replace']).includes(data.operation))
        if (data.action === 'arm') {
          assert.equal(barrier, undefined); assert.equal(held, undefined)
          barrier = data.operation
          if (data.operation === 'replace') {
            assert.equal(transportCommand, undefined)
            transportCommand = { operation: 'prepare' }; armedReply = response
            armTimer = setTimeout(() => {
              failure ??= new Error('Replacement connection did not become ready before the held read')
              armedReply?.writeHead(504).end(); armedReply = undefined
            }, 10_000)
            return
          }
        } else if (data.action === 'intervene') {
          assert.equal(data.operation, barrier); assert.ok(held && !held.writableEnded)
          assert.ok(['cancel', 'replace'].includes(data.operation)); assert.equal(transportCommand, undefined)
          transportCommand = { operation: data.operation }
        } else {
          assert.equal(data.action, 'release'); assert.equal(data.operation, barrier)
          assert.ok(held && !held.writableEnded, 'The native read must be refused before its callback is released')
          if (data.operation === 'session') {
            assert.equal(turns.get('pendingsession'), 1)
            assert.equal(sessionCancelAccepted, true); assert.ok(sessionProof?.userAbortedTurn)
            assert.deepEqual(transportReports.map(report => report.kind), ['session-cancel-requested', 'session-cancel-refused'])
          } else assert.equal(turns.get('pending' + data.operation), 2, 'The model must receive the refusal while the native callback is held')
          interventions.push({ operation: barrier, refusedBeforeRelease: true })
          clearTimeout(holdTimer); held.writeHead(200).end(); held = undefined; barrier = undefined
        }
        json(response, {}); return
      }
      if (path === '/network/transport') {
        assert.equal(lifecycle || sessionCancel, true); assert.equal(request.headers.authorization, 'Bearer ' + transportSecret)
        assert.ok(Array.isArray(data.reports) && data.reports.length <= 8)
        for (const report of data.reports) {
          assert.ok((sessionCancel ? ['session-cancel-requested', 'session-cancel-refused'] : ['replacement-ready', 'old-connection-closed', 'revoked-read']).includes(report.kind))
          if (sessionCancel) {
            assert.equal(barrier, 'session'); assert.ok(held && !held.writableEnded)
            assert.ok(Number.isSafeInteger(report.callId) && report.callId > 0)
            if (report.kind === 'session-cancel-refused') {
              assert.equal(transportReports.at(-1)?.kind, 'session-cancel-requested')
              assert.equal(report.callId, transportReports.at(-1).callId)
              assert.match(report.error, /Browser action cancelled/u)
            }
          }
          if (report.kind === 'revoked-read') assert.match(report.error, /Browser action cancelled|The Agent Browser connection has closed/u)
          if (report.kind === 'replacement-ready') {
            assert.equal(barrier, 'replace'); assert.equal(held, undefined)
            assert.ok(armedReply && !armedReply.writableEnded)
            assert.equal(turns.has('pendingreplace'), false, 'Replacement readiness must precede the old-connection read')
            clearTimeout(armTimer); json(armedReply, {}); armedReply = undefined
          }
          transportReports.push(report); assert.ok(transportReports.length <= 8)
        }
        json(response, transportCommand ?? {}); transportCommand = undefined; return
      }
      if (path === '/network/page-input') {
        assert.ok(['', '?document=2'].includes(data.document))
        assert.ok(['pointermove', 'pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click', 'DOMContentLoaded', 'load', 'pageshow'].includes(data.event))
        assert.equal(typeof data.trusted, 'boolean'); assert.equal(typeof data.focus, 'boolean')
        assert.ok(['visible', 'hidden'].includes(data.visibility) && ['loading', 'interactive', 'complete'].includes(data.ready))
        assert.equal(typeof data.target, 'string'); assert.ok(data.target.length <= 32)
        assert.ok([data.x, data.y].every(value => value === null || Number.isFinite(value)))
        assert.ok(['x', 'y', 'width', 'height'].every(key => Number.isFinite(data.rect[key])))
        assert.ok(pageInput.length < 128)
        pageInput.push(data); json(response, {}); return
      }
      if (path === '/network/page-step') {
        assert.ok(['', '?document=2'].includes(data.document) && Number.isSafeInteger(data.run) && data.run > 0)
        assert.ok(['start', 'main', 'foreign', 'frame', 'done', 'error'].includes(data.step))
        assert.ok(pageSteps.length < 64)
        pageSteps.push(data); json(response, {}); return
      }
      if (path === '/network/status') {
        if (barrier === 'session') sessionProof ??= observeAbort({ sessionId: binding.sessionId, tabId: binding.tabId, index: indexes.get('listreturned') })
        json(response, { ...receipts, lifecycle, sessionCancel, barrier,
          readPending: Boolean(held && !held.writableEnded), transportReports, sessionProof }); return
      }
      if (path === '/network/session-cancelled') {
        assert.equal(sessionCancel, true); assert.equal(data.accepted, true)
        assert.equal(data.sessionId, binding.sessionId); assert.equal(barrier, 'session')
        assert.ok(held && !held.writableEnded); sessionCancelAccepted = true
        json(response, {}); return
      }
      if (path === '/network/bind') {
        assert.equal(binding, undefined)
        assert.ok(Number.isSafeInteger(data.tabId) && Number.isSafeInteger(data.document) && data.tabId !== data.personal)
        if (sessionCancel) assert.equal(typeof data.sessionId, 'string')
        binding = data; json(response, {}); return
      }
      if (path === '/network/verify') {
        assert.equal(data.tabId, binding.tabId); assert.equal(data.personal, binding.personal)
        assert.ok(phases.includes(data.phase) && data.phase !== 'setup')
        assert.equal(turns.get(data.phase), counts[data.phase])
        if (phases.indexOf(data.phase) >= phases.indexOf('navigate')) assert.notEqual(data.document, binding.document)
        else assert.equal(data.document, binding.document)
        if (data.phase === 'collectreturned') assert.equal(receipts.main, 3)
        verified.push(data.phase); json(response, {}); return
      }
      if (path === '/network/finished') {
        assert.equal(data.tabId, binding.tabId); assert.equal(data.personal, binding.personal)
        assert.deepEqual(receipts, { main: lifecycle ? 5 : 3, frame: lifecycle ? 5 : 3, foreign: lifecycle ? 5 : 3, personal: 1 })
        assert.deepEqual(verified, phases.slice(1))
        finished = true; json(response, {}); return
      }
      if (request.method !== 'POST' || !path.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = data.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content)).findLast(text => /NETWORK [a-z]+/u.test(text))
      const phase = /NETWORK ([a-z]+)/u.exec(goal ?? '')?.[1], seq = turns.get(phase) ?? 0
      if (toolTurn) assert.ok(phases.includes(phase))
      if (phase === 'aftersession' && seq === 0) {
        const cancelled = data.messages.find(message => message.role === 'tool' && message.tool_call_id === 'network-pendingsession-0')
        assert.ok(cancelled, 'The next model context must retain its cancelled tool result')
        assert.equal(cancelled.content, 'Error: browser action cancelled')
        toolResults.set(cancelled.tool_call_id, { text: cancelled.content, isError: true })
      }
      const target = { tab_id: binding?.tabId }
      let actions
      if (phase === 'setup' || phase === 'navigate') actions = [['browser_navigate', { url: base + '/network/agent' + (phase === 'navigate' ? '?document=2' : ''), ...target }], ['browser_wait_for', { text: 'Network ready', time: 8, ...target }]]
      else if (phase?.startsWith('collect')) actions = [['browser_snapshot', target], ['browser_click', { index: indexes.get('button'), ...target }], ['browser_wait_for', { text: 'Network settled ' + (phase === 'collectafterreplace' ? 4 : phase === 'collectafterhold' ? 3 : phase === 'collectreturned' ? 2 : 1), time: 8, ...target }]]
      else if (phase?.startsWith('list') || phase === 'filtered') actions = [['browser_network_requests', { static: phase !== 'filtered', ...phase === 'filtered' ? { filter: '/API/i' } : {}, ...target }]]
      else actions = [['browser_network_request', { index: indexes.get(['pendingcancel', 'aftercancel', 'pendingtakeover', 'aftertakeover', 'pendingsession', 'aftersession'].includes(phase) ? 'listreturned'
        : ['pendingreplace', 'afterreplace'].includes(phase) ? 'listafterhold' : phase === 'headersafterreplace' ? 'listafterreplace'
          : ['stale'].includes(phase) ? 'initial' : ['paused', 'resumed'].includes(phase) ? 'new' : 'initial'),
        ...phase === 'request' ? { part: 'request-headers' } : phase === 'response' ? { part: 'response-headers' }
          : phase === 'bodyrequest' ? { part: 'request-body' } : phase === 'bodyresponse' ? { part: 'response-body' } : {}, ...target }]]
      if (diagnosticPhases.has(phase)) actions.push(['browser_state', target])
      if (toolTurn && seq > 0) {
        const previous = data.messages.findLast(message => message.role === 'tool')
        const call = issued.get(previous?.tool_call_id)
        assert.ok(call, 'A model result must refer to its issued fixture call')
        assert.equal(call.phase, phase)
        assert.equal(previous.tool_call_id, 'network-' + phase + '-' + (seq - 1))
        assert.equal(typeof previous.content, 'string')
        const text = previous.content
        clean(text)
        toolResults.set(previous.tool_call_id, { text, isError: ['bodyrequest', 'bodyresponse', 'paused', 'pendingcancel', 'pendingtakeover', 'pendingreplace'].includes(phase) })
        if (call.name === 'browser_snapshot') {
          const observed = /\[(\d+)\]<button[^>]*>\s*Fetch network fixture/u.exec(text)
          assert.ok(observed, text); indexes.set('button', Number(observed[1]))
          actions[1][1].index = indexes.get('button')
        } else if (call.name === 'browser_navigate') assert.match(text, /Navigated/u)
        else if (call.name === 'browser_wait_for') {
          if (!/Wait completed/u.test(text)) {
            failure ??= new Error('Network ' + phase + ' wait failed: ' + text.slice(0, 512))
            diagnosticPhases.add(phase); actions.push(['browser_state', target])
          }
        } else if (call.name === 'browser_state') diagnosticStates.set(phase, text.slice(0, 16_000))
        else if (call.name === 'browser_click') assert.match(text, /Clicked element/u)
        else if (call.name === 'browser_network_requests') {
          const observed = /\[(\d+)\] POST http:\/\/127\.0\.0\.1:\d+\/network\/api 200/u.exec(text)
          assert.ok(observed, text)
          const index = Number(observed[1])
          if (phase === 'listnew') assert.ok(index > indexes.get('initial'), 'A new document must not reuse an observed index')
          if (phase === 'listreturned') assert.ok(index > indexes.get('new'), 'Return after takeover must not reuse an observed index')
          if (phase === 'listafterhold') assert.ok(index > indexes.get('listreturned'), 'A revoked read must not revive the earlier observation')
          if (phase === 'listafterreplace') assert.ok(index > indexes.get('listafterhold'), 'A new connection must not reuse an issued index')
          indexes.set(phase === 'list' ? 'initial' : phase === 'listnew' ? 'new' : phase, index)
        } else if (['bodyrequest', 'bodyresponse'].includes(phase)) assert.match(text, /Network body inspection is unavailable/u)
        else if (phase === 'pendingcancel') assert.match(text, /Browser action cancelled/u)
        else if (phase === 'pendingtakeover') assert.match(text, /The user took over/u)
        else if (phase === 'pendingreplace') assert.match(text, /The Agent Browser connection has closed/u)
        else if (phase === 'paused') assert.match(text, /The user took over/u)
        else if (['stale', 'resumed', 'aftertakeover', 'afterreplace'].includes(phase)) assert.match(text, /Action failed: Request is unavailable or expired/u)
        else {
          const start = text.indexOf('{'), end = text.lastIndexOf('}')
          const detail = JSON.parse(text.slice(start, end + 1))
          if (['headers', 'aftercancel', 'headersafterreplace', 'aftersession'].includes(phase)) {
            assert.equal(detail.method, 'POST'); assert.equal(detail.url, base + '/network/api'); assert.equal(detail.status, 200)
            assert.deepEqual(detail.requestHeaders, { accept: 'application/json', 'content-type': 'text/plain' })
            assert.equal(detail.responseHeaders['content-type'], 'application/json'); assert.equal(detail.responseHeaders['cache-control'], 'no-store')
            assert.ok(Object.keys(detail.responseHeaders).every(name => ['content-type', 'content-length', 'cache-control'].includes(name)))
          } else if (phase === 'request') assert.deepEqual(detail, { accept: 'application/json', 'content-type': 'text/plain' })
          else { assert.equal(detail['content-type'], 'application/json'); assert.equal(detail['cache-control'], 'no-store') }
        }
      }
      const action = toolTurn ? actions[seq] : undefined
      if (toolTurn) {
        assert.ok(seq <= actions.length)
        if (action) assert.ok(data.tools.some(tool => tool.function?.name === action[0]), action[0])
        turns.set(phase, seq + 1)
      }
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'network-fixture', model: data.model,
        object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n')
      if (action) {
        const id = 'network-' + phase + '-' + seq
        issued.set(id, { name: action[0], phase })
        send({ role: 'assistant', tool_calls: [{ index: 0, id, type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
        send({}, 'tool_calls')
      } else { send({ role: 'assistant', content: toolTurn ? diagnosticPhases.has(phase) ? 'Network diagnostic collected.' : 'Network ' + phase + ' complete' : 'Network fixture' }, null); send({}, 'stop') }
      response.end('data: [DONE]\n\n')
    } catch (error) { failure ??= error; response.writeHead(500).end(String(error)) }
  })
  return { server, foreign, toolResults, get failure() { return failure },
    diagnostic() { return { turns: Object.fromEntries(turns), receipts, verified, pageSteps, pageInput, states: Object.fromEntries(diagnosticStates), interventions, transportReports, readPending: Boolean(held), sessionProof, sessionCancelAccepted } }, check() {
    if (failure) throw failure
    assert.equal(finished, true); assert.deepEqual(Object.fromEntries(turns), counts)
    assert.equal(issued.size, lifecycle ? 40 : sessionCancel ? 27 : 25); assert.equal(toolResults.size, issued.size)
    if (sessionCancel) {
      assert.equal(sessionCancelAccepted, true); assert.ok(sessionProof?.userAbortedTurn)
      assert.deepEqual(interventions, [{ operation: 'session', refusedBeforeRelease: true }])
      assert.deepEqual(transportReports.map(report => report.kind), ['session-cancel-requested', 'session-cancel-refused'])
      assert.equal(held, undefined); assert.equal(barrier, undefined)
    }
    if (lifecycle) {
      assert.deepEqual(interventions, ['cancel', 'takeover', 'replace'].map(operation => ({ operation, refusedBeforeRelease: true })))
      assert.equal(held, undefined); assert.equal(barrier, undefined)
      assert.deepEqual(transportReports.map(report => report.kind), ['revoked-read', 'replacement-ready', 'old-connection-closed', 'revoked-read'])
    }
    for (const { text } of toolResults.values()) clean(text)
    for (const event of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
      const input = pageInput.filter(row => row.event === event)
      assert.deepEqual(input.map(row => row.document), ['', ...Array(lifecycle ? 4 : 2).fill('?document=2')], 'The native gesture must reach each source document: ' + event)
      assert.ok(input.every(row => row.trusted && row.target === 'fetch' && row.x >= row.rect.x && row.x < row.rect.x + row.rect.width
        && row.y >= row.rect.y && row.y < row.rect.y + row.rect.height), 'Native input must hit the observed button with trusted events')
    }
    return { assignedTab: binding.tabId, mainRequests: receipts.main, childFrameRequests: receipts.frame,
      foreignOriginRequests: receipts.foreign, personalTabRequests: receipts.personal, headersSanitized: true,
      trustedSourceClicks: lifecycle ? 5 : 3, requestIndexesExpired: true, bodyPartsRefused: true,
      ...lifecycle ? { pendingCancelRefusedBeforeRelease: true, pendingTakeoverRefusedBeforeRelease: true,
        pendingDisconnectRefusedBeforeRelease: true, replacementExpiredPriorIndex: true, replacementCaptureRecovered: true } : {},
      ...sessionCancel ? { sessionCancelAccepted: true, sessionCancelReachedNative: true, sessionCancelRefusedBeforeRelease: true,
        sessionUserAbortLogged: true, sessionCancelledResultReplayed: true, sessionRecoveredSameTab: true, sessionCancellation: sessionProof } : {},
      modelRequests: [...turns.values()].reduce((a, b) => a + b, 0) }
  }, async close() {
    clearTimeout(holdTimer); clearTimeout(armTimer); held?.destroy(); armedReply?.destroy(); held = undefined; armedReply = undefined
    for (const current of [server, foreign]) { current.closeAllConnections(); if (current.listening) await new Promise(resolve => current.close(resolve)) }
  } }
}
