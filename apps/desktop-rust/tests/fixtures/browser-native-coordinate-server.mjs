import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { createServer } from 'node:http'

const golden = JSON.parse(await readFile(new URL('./browser-native-coordinate.expected.json', import.meta.url), 'utf8'))
const phases = ['setup', 'visual', 'left', 'double', 'triple', 'middle', 'right', 'outside', 'file', 'label', 'frame', 'replace', 'document', 'pending', 'paused', 'returned']

export function coordinateFixture({ onVerify = async () => {} } = {}) {
  const turns = new Map()
  const receipts = []
  const newDocumentInput = []
  const verified = []
  const toolResults = new Map()
  let binding
  let mode = 'normal'
  let phase
  let held
  let holdTimer
  let failure
  let finished = false
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const server = createServer(async (request, response) => {
    response.setHeader('Access-Control-Allow-Origin', '*')
    try {
      const base = 'http://127.0.0.1:' + server.address().port
      const url = new URL(request.url, base)
      let raw = ''
      for await (const chunk of request) raw += chunk.toString()
      const data = raw ? JSON.parse(raw) : undefined
      if (request.method === 'GET' && url.pathname === '/coordinate/personal') {
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Coordinate personal page</title><p>User personal page</p>')
        return
      }
      if (request.method === 'GET' && ['/coordinate/agent', '/coordinate/new'].includes(url.pathname)) {
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>Coordinate Agent page</title><style>body{margin:0;min-height:2400px}canvas{position:absolute;left:40px;top:40px;width:140px;height:80px;background:#2165cf}input{position:absolute;left:220px;top:150px;width:160px;height:32px}label{position:absolute;left:220px;top:200px}iframe{position:absolute;left:220px;top:260px;width:160px;height:60px}</style>'
          + '<h1>Coordinates ready</h1><canvas id="canvas"></canvas><input id="file" type="file"><label for="file">Choose fixture file</label><iframe src="/coordinate/frame"></iframe><script>'
          + 'const path=location.pathname;const record=data=>fetch("/coordinate/receipt",{method:"POST",keepalive:true,body:JSON.stringify({path,...data})});'
          + 'const wire=target=>{target.onpointerdown=e=>{const mode=new XMLHttpRequest();mode.open("GET","/coordinate/input-mode",false);mode.send();const value=JSON.parse(mode.responseText).value;'
          + 'if(value==="replace"){const next=e.currentTarget.cloneNode();wire(next);e.currentTarget.replaceWith(next);void record({event:"replace",trusted:e.isTrusted})}'
          + 'if(value==="document"){void record({event:"document",trusted:e.isTrusted});location.replace("/coordinate/new")}};'
          + 'target.addEventListener("mousedown",e=>{if(e.button===1)e.preventDefault()});'
          + 'for(const type of ["click","auxclick","contextmenu"])target.addEventListener(type,e=>{if(type!=="contextmenu")e.preventDefault();if((type==="click"&&e.button===0)||(type==="auxclick"&&e.button===1)||(type==="contextmenu"&&e.button===2))void record({event:"canvas",button:e.button,detail:e.detail,x:e.clientX,y:e.clientY,trusted:e.isTrusted})});};wire(document.getElementById("canvas"));'
          + 'if(path==="/coordinate/new")for(const kind of ["pointerdown","mousedown","pointerup","mouseup","click"])document.addEventListener(kind,e=>{if(e.target.closest("#canvas"))void record({event:"new-input",kind,button:e.button,detail:e.detail,x:e.clientX,y:e.clientY,trusted:e.isTrusted})});'
          + '</script>')
        return
      }
      if (request.method === 'GET' && url.pathname === '/coordinate/frame') {
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><button id="child">Child frame</button><script>document.getElementById("child").onclick=()=>void fetch("/coordinate/receipt",{method:"POST",body:JSON.stringify({path:"frame",event:"forbidden"})})</script>')
        return
      }
      if (url.pathname === '/coordinate/register') {
        assert.equal(binding, undefined)
        assert.ok(Number.isSafeInteger(data.tabId) && Number.isSafeInteger(data.document) && data.tabId !== data.personal)
        binding = data
        json(response, {})
        return
      }
      if (url.pathname === '/coordinate/mode' && request.method === 'POST') {
        assert.ok(['normal', 'replace', 'document', 'hold'].includes(data.value))
        mode = data.value
        json(response, {})
        return
      }
      if (url.pathname === '/coordinate/input-mode') { json(response, { value: mode }); return }
      if (url.pathname === '/coordinate/hold') {
        if (mode !== 'hold') { response.writeHead(204).end(); return }
        assert.equal(held, undefined)
        held = response
        holdTimer = setTimeout(() => {
          failure ??= new Error('Coordinate input gate expired before takeover')
          held?.writeHead(504).end()
          held = undefined
        }, 15_000)
        return
      }
      if (url.pathname === '/coordinate/pending') { json(response, { held: held !== undefined }); return }
      if (url.pathname === '/coordinate/release') {
        assert.ok(held && verified.includes('takeover') && data.tabId === binding.tabId)
        const deadline = Date.now() + 5000
        while (held && !toolResults.has('coordinate-pending-0') && Date.now() < deadline) {
          await new Promise(resolve => setTimeout(resolve, 25))
        }
        assert.ok(held && toolResults.get('coordinate-pending-0')?.isError === true,
          'The pending coordinate result must be refused before the browser callback is released')
        clearTimeout(holdTimer)
        held.writeHead(200).end('Released')
        held = undefined
        json(response, {})
        return
      }
      if (url.pathname === '/coordinate/receipt') {
        assert.ok(['/coordinate/agent', '/coordinate/new'].includes(data.path))
        assert.equal(data.trusted, true)
        if (data.event === 'new-input' || data.event === 'new-pointer-up') {
          assert.notEqual(phase, 'document', 'Input from the previous document reached the replacement')
          newDocumentInput.push({ ...data, phase })
          json(response, {})
          return
        }
        assert.ok(['canvas', 'replace', 'document'].includes(data.event))
        if (phase === 'document' || data.event === 'document') {
          assert.equal(data.path, '/coordinate/agent', 'Input from the previous document reached the replacement')
        }
        receipts.push({ ...data, phase })
        json(response, {})
        return
      }
      if (url.pathname === '/coordinate/verify') {
        assert.ok(golden.verifiedPhases.includes(data.phase) && data.tabId === binding.tabId && data.personal === binding.personal)
        assert.ok(Number.isSafeInteger(data.document))
        if (['document', 'takeover', 'paused', 'returned'].includes(data.phase)) assert.notEqual(data.document, binding.document)
        else assert.equal(data.document, binding.document)
        const expectedCanvas = golden.canvasEvents.find(row => row.phase === data.phase)
        if (expectedCanvas) {
          const received = () => receipts.some(row => row.event === 'canvas' && row.phase === expectedCanvas.phase
            && row.button === expectedCanvas.button && row.detail === expectedCanvas.detail)
          const deadline = Date.now() + 4000
          while (!received() && !failure && Date.now() < deadline) {
            await new Promise(resolve => setTimeout(resolve, 25))
          }
          assert.ok(received(), 'No matching trusted canvas event for ' + data.phase
            + '. Canvas receipts: ' + JSON.stringify(receipts.filter(row => row.phase === data.phase))
            + '. New document input: ' + JSON.stringify(newDocumentInput.filter(row => row.phase === data.phase)))
        }
        try {
          await onVerify(data.phase)
        } catch (error) {
          throw new Error('Native desktop sample failed during ' + data.phase + ': ' + error.message, { cause: error })
        }
        verified.push(data.phase)
        json(response, {})
        return
      }
      if (url.pathname === '/coordinate/finished') {
        assert.equal(data.tabId, binding.tabId)
        assert.equal(data.personal, binding.personal)
        finished = true
        json(response, {})
        return
      }
      if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = data.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content)).findLast(text => /COORDINATE [a-z]+/u.test(text))
      const current = /COORDINATE ([a-z]+)/u.exec(goal ?? '')?.[1]
      if (toolTurn) { assert.ok(phases.includes(current)); phase = current }
      const seq = turns.get(current) ?? 0
      const actions = current === 'setup' ? [
        ['browser_navigate', { url: base + '/coordinate/agent' }], ['browser_wait_for', { text: 'Coordinates ready', time: 8 }],
      ] : current === 'visual' ? [
        ['browser_screenshot', { filename: 'coordinate-reference.png' }],
        ['browser_screenshot', { filename: 'coordinate-canvas.png', clip: { x: 60, y: 55, width: 32, height: 20 } }],
        ['browser_screenshot', { filename: 'coordinate-document.png', full_page: true }],
      ] : [
        ['browser_click_at', { x: current === 'outside' ? 100_000 : ['file', 'label', 'frame'].includes(current) ? 250 : current === 'left' ? 80.5 : 80,
          y: current === 'file' ? 165 : current === 'label' ? 210 : current === 'frame' ? 280 : current === 'left' ? 80.75 : 80,
          button: ['middle', 'right'].includes(current) ? current : 'left', click_count: current === 'double' ? 2 : current === 'triple' ? 3 : 1,
          tab_id: binding?.tabId }],
      ]
      if (toolTurn && seq > 0) {
        const result = data.messages.findLast(message => message.role === 'tool')
        const text = typeof result?.content === 'string' ? result.content : JSON.stringify(result?.content)
        assert.ok(text)
        const clicked = /^(?:Clicked element|Clicked browser viewport)/u.test(text)
        const refused = ['outside', 'file', 'label', 'frame', 'replace', 'pending', 'paused'].includes(current)
          || (current === 'document' && !clicked)
        if (current !== 'setup') toolResults.set(result.tool_call_id, { text, isError: refused })
        if (current === 'setup') assert.match(text, seq === 1 ? /Navigated/u : /Wait completed/u)
        else if (current === 'visual') {
          const modes = ['viewport', 'clip', 'full-page']
          assert.ok(text.includes('Browser screenshot of tab [' + binding.tabId + ']'), 'Capture ' + modes[seq - 1] + ' failed: ' + text)
          assert.ok(text.includes('/coordinate/agent'))
          assert.ok(text.includes('Mode: ' + modes[seq - 1]))
          assert.match(text, /CSS viewport: [0-9.]+x[0-9.]+/u)
          assert.ok(text.includes('PNG pixel (u,v) maps to viewport CSS'))
          if (seq === 2) assert.match(text, /\(60 \+ u .*? 32\/\d+, 55 \+ v .*? 20\/\d+\)/u)
        }
        else if (refused) {
          assert.match(text, /Action failed:|The user took over|Browser document changed|Browser action cancelled|coordinate target|coordinates|No node found|File selection|main Browser document/iu, current + ': ' + text)
          if (current === 'paused') assert.match(text, /The user took over/u)
        } else assert.match(text, /Clicked element|Clicked browser viewport/u)
      }
      const action = toolTurn ? actions[seq] : undefined
      if (action) assert.ok(data.tools.some(tool => tool.function?.name === action[0]), action[0])
      if (toolTurn) turns.set(current, seq + 1)
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
        id: 'coordinate-fixture', model: data.model, object: 'chat.completion.chunk', created: 0,
        choices: [{ index: 0, delta, finish_reason }],
      }) + '\n\n')
      if (action) {
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'coordinate-' + current + '-' + seq,
          type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
        send({}, 'tool_calls')
      } else {
        send({ role: 'assistant', content: toolTurn ? 'Coordinate ' + current + ' complete' : 'Coordinate fixture' }, null)
        send({}, 'stop')
      }
      response.end('data: [DONE]\n\n')
    } catch (error) {
      failure ??= error
      response.writeHead(500).end(String(error))
    }
  })
  return {
    server, toolResults,
    get failure() { return failure },
    check() {
      if (failure) throw failure
      assert.equal(finished, true)
      assert.equal(held, undefined)
      assert.deepEqual(verified, golden.verifiedPhases)
      assert.deepEqual(Object.fromEntries(turns), Object.fromEntries(phases.map(phase => [phase, phase === 'setup' ? 3 : phase === 'visual' ? 4 : 2])))
      const canvas = receipts.filter(row => row.event === 'canvas')
      const regularCanvas = canvas.filter(row => row.phase !== 'document')
      assert.deepEqual(regularCanvas.map(({ phase, button, detail }) => ({ phase, button, detail })), golden.canvasEvents)
      assert.ok(canvas.length <= regularCanvas.length + 1)
      assert.ok(canvas.every(row => row.x === 80 && row.y === 80), 'Each trusted event must hit the validated whole CSS pixel')
      assert.deepEqual(receipts.filter(row => row.event !== 'canvas').map(row => row.event), ['replace', 'document'])
      return { assignedTab: binding.tabId, personalTabPreserved: true, trustedCanvasEvents: golden.canvasEvents.length, replacedTargetsRejected: true, documentInputStayedOnOriginalPage: true, pendingRefusedBeforeRelease: true, takeoverReturned: true }
    },
    close() {
      clearTimeout(holdTimer)
      held?.end()
      server.closeAllConnections()
      return new Promise(resolve => server.close(resolve))
    },
  }
}
