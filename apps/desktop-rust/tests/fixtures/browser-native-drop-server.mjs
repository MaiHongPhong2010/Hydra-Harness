// Loopback receipts and scripted model for hidden native drop acceptance.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { createServer } from 'node:http'

const GOALS = ['Drop fixture open', 'Drop approved files', 'Drop plain text', 'Drop blocked files',
  'Drop rejected files', 'Drop stale element', 'Drop stale document', 'Drop revoked files', 'Drop fresh files']
const COUNTS = [4, 4, 4, 3, 3, 3, 4, 3, 4]
const hash = bytes => createHash('sha256').update(bytes).digest('hex')

export function dropFixture({ approved, revokedPath, plainText }) {
  assert.equal(approved.length, 2)
  const manifest = { approvedPaths: approved.map(file => file.path), revokedPath, plainText }
  const turns = new Map()
  const indexes = new Map()
  const receipts = []
  const issuedDrops = new Map()
  const observedDrops = new Map()
  const controls = new Set()
  let tabId
  let verified = false
  let replacing = false
  let replaced = false
  let failure
  let closed = false
  const json = (response, value) => response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value))
  const sendReplacement = response => response.write('data: {"replace":true}\n\n')
  const replaceTarget = async () => {
    assert.equal(replacing, false)
    replacing = true
    for (const control of controls) if (control.page === '/drop/agent') sendReplacement(control.response)
    const until = Date.now() + 8000
    while (!replaced) {
      if (closed || Date.now() > until) throw new Error('The assigned document did not acknowledge its target replacement')
      await new Promise(resolve => setTimeout(resolve, 25))
    }
  }
  const check = (requireVerified = true) => {
    if (failure) throw failure
    assert.ok(Number.isSafeInteger(tabId) && tabId > 0, 'The native renderer must register its assigned tab')
    assert.deepEqual(Object.fromEntries(turns), Object.fromEntries(GOALS.map((goal, index) => [goal, COUNTS[index]])))
    assert.equal(replaced, true)
    assert.equal(receipts.length, 3)
    assert.equal(issuedDrops.size, GOALS.length - 1)
    assert.equal(observedDrops.size, issuedDrops.size)
    if (requireVerified) assert.equal(verified, true, 'The renderer must verify personal foreground and text-only policy')
    return { tabId, dropEvents: receipts.length, fileSha256: receipts.flatMap(receipt => receipt.files.map(file => hash(Buffer.from(file.base64, 'base64')))),
      textSha256: hash(Buffer.from(plainText)), trustedEvents: true, explicitAssignedTab: true,
      staleElementRejected: true, staleDocumentRejected: true, takeoverRejected: true,
      modelRequests: [...turns.values()].reduce((total, value) => total + value, 0) }
  }
  const server = createServer(async (request, response) => {
    try {
      const origin = request.headers.origin
      if (new RegExp('^http://127[.]0[.]0[.]1:[0-9]{1,5}$', 'u').test(origin ?? '')) response.setHeader('Access-Control-Allow-Origin', origin)
      response.setHeader('Vary', 'Origin')
      const url = new URL(request.url, 'http://127.0.0.1')
      const path = url.pathname
      if (request.method === 'OPTIONS' && ['/drop/manifest', '/drop/register', '/drop/verified'].includes(path)) {
        response.setHeader('Access-Control-Allow-Methods', 'GET, POST')
        response.setHeader('Access-Control-Allow-Headers', 'Content-Type')
        response.writeHead(204).end(); return
      }
      if (request.method === 'GET' && path === '/drop/manifest') { json(response, manifest); return }
      if (request.method === 'GET' && ['/drop/agent', '/drop/personal'].includes(path)) {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
          '<!doctype html><title>' + (path === '/drop/agent' ? 'Agent drop fixture' : 'Personal drop fixture') + '</title>'
          + '<button id="target" data-generation="1" style="margin:40px;width:240px;height:120px">Fixture drop target</button><output id="receipt">Pending drop</output>'
          + '<script>const route=location.pathname+location.search;'
          + 'const control=new EventSource("/drop/control?page="+encodeURIComponent(route));'
          + 'control.onmessage=async event=>{if(!JSON.parse(event.data).replace)return;'
          + 'const old=document.getElementById("target"),next=old.cloneNode(true);next.dataset.generation=String(Number(old.dataset.generation)+1);old.replaceWith(next);'
          + 'await fetch("/drop/replaced",{method:"POST",body:JSON.stringify({page:route,generation:Number(next.dataset.generation)})});};'
          + 'document.ondragover=event=>event.preventDefault();'
          + 'document.ondrop=async event=>{event.preventDefault();const target=event.target.closest("#target");if(!target)return;'
          + 'const files=[...event.dataTransfer.files],text=event.dataTransfer.getData("text/plain"),types=[...event.dataTransfer.types],trusted=event.isTrusted;'
          + 'const payload={path:location.pathname,target:target.id,generation:Number(target.dataset.generation),text,types,trusted,files:await Promise.all(files.map(async file=>({name:file.name,type:file.type,base64:btoa(String.fromCharCode(...new Uint8Array(await file.arrayBuffer())))})))};'
          + 'const result=await fetch("/drop/receipt",{method:"POST",body:JSON.stringify(payload)});'
          + 'document.getElementById("receipt").textContent=result.ok?"Drop received "+(await result.json()).count:"Drop rejected";};</script>',
        )
        return
      }
      if (request.method === 'GET' && path === '/drop/control') {
        const page = url.searchParams.get('page')
        assert.ok(['/drop/agent', '/drop/agent?new-document=1', '/drop/personal'].includes(page))
        response.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store' })
        response.write(': ready\n\n')
        const control = { page, response }; controls.add(control)
        request.once('close', () => controls.delete(control))
        if (replacing && !replaced && page === '/drop/agent') sendReplacement(response)
        return
      }
      let text = ''
      for await (const chunk of request) { text += chunk.toString(); assert.ok(text.length <= 1024 * 1024) }
      const data = text ? JSON.parse(text) : undefined
      if (request.method === 'POST' && path === '/drop/register') {
        assert.equal(tabId, undefined)
        assert.equal(turns.get(GOALS[0]), COUNTS[0])
        assert.ok(Number.isSafeInteger(data.tabId) && data.tabId > 0)
        tabId = data.tabId; json(response, { registered: true }); return
      }
      if (request.method === 'POST' && path === '/drop/replaced') {
        assert.equal(replacing, true); assert.equal(replaced, false)
        assert.deepEqual(data, { page: '/drop/agent', generation: 2 })
        replaced = true; json(response, { replaced: true }); return
      }
      if (request.method === 'POST' && path === '/drop/receipt') {
        assert.equal(data.path, '/drop/agent', 'A personal or foreign document received the drop')
        assert.equal(data.target, 'target'); assert.equal(data.generation, 1)
        assert.equal(data.trusted, true, 'The drop must come through trusted native input')
        const sequence = receipts.length
        assert.ok(sequence < 3, 'An unexpected drop bypassed its policy or lease check')
        const phase = sequence === 0 ? GOALS[1] : sequence === 1 ? GOALS[2] : GOALS[8]
        assert.equal([...turns.keys()].at(-1), phase, 'An unapproved scenario delivered data')
        const expected = sequence === 1 ? [] : sequence === 0 ? approved : [approved[0]]
        assert.deepEqual(data.files.map(file => file.name), expected.map(file => file.name))
        for (let index = 0; index < expected.length; index++) assert.deepEqual(Buffer.from(data.files[index].base64, 'base64'), expected[index].contents)
        assert.equal(data.text, sequence === 1 ? plainText : '')
        assert.ok(data.types.includes(sequence === 1 ? 'text/plain' : 'Files'))
        receipts.push(data); json(response, { count: receipts.length }); return
      }
      if (request.method === 'POST' && path === '/drop/verified') {
        assert.deepEqual(data, { tabId, personalPreserved: true, textWhileUploadsBlocked: true })
        assert.equal(verified, false); check(false); verified = true
        json(response, { verified: true }); return
      }
      if (request.method !== 'POST' || !path.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = data.messages?.filter(message => message.role === 'user').map(message => JSON.stringify(message.content))
        .findLast(content => GOALS.some(goal => content.includes(goal)))
      const phase = GOALS.find(goal_ => goal?.includes(goal_))
      if (toolTurn) assert.ok(phase, 'The model request must retain the explicit fixture goal')
      const seq = turns.get(phase) ?? 0
      const result = data.messages?.findLast(message => message.role === 'tool')
      const last = JSON.stringify(result)
      const callId = result?.tool_call_id
      if (toolTurn && issuedDrops.has(callId)) {
        assert.equal(typeof result.content, 'string')
        const entry = { text: result.content, isError: issuedDrops.get(callId) }
        if (observedDrops.has(callId)) assert.deepEqual(observedDrops.get(callId), entry)
        observedDrops.set(callId, entry)
      }
      const base = 'http://127.0.0.1:' + server.address().port
      if (toolTurn && phase !== GOALS[0]) {
        assert.ok(Number.isSafeInteger(tabId))
        if (seq === 1) {
          const observed = /\[(\d+)\]<button> Fixture drop target/u.exec(last)
          assert.ok(observed, last); indexes.set(phase, Number(observed[1]))
          if (phase === GOALS[5]) await replaceTarget()
        }
      }
      const target = { tab_id: tabId }
      const snapshot = ['browser_snapshot', target]
      const drop = (paths, payload) => ['browser_drop', { index: indexes.get(phase), ...(paths ? { paths } : {}), ...(payload ? { data: payload } : {}), ...target }]
      const wait = count => ['browser_wait_for', { text: 'Drop received ' + count, time: 8, ...target }]
      const actions = phase === GOALS[0] ? [
        ['browser_navigate', { url: base + '/drop/agent' }], ['browser_wait_for', { text: 'Fixture drop target', time: 8 }], ['browser_snapshot', {}],
      ] : phase === GOALS[1] ? [snapshot, drop(manifest.approvedPaths), wait(1)]
        : phase === GOALS[2] ? [snapshot, drop(undefined, { 'text/plain': plainText }), wait(2)]
          : phase === GOALS[6] ? [snapshot, ['browser_navigate', { url: base + '/drop/agent?new-document=1', ...target }], drop([revokedPath])]
            : phase === GOALS[8] ? [snapshot, drop([manifest.approvedPaths[0]]), wait(3)]
              : [snapshot, drop([revokedPath])]
      const action = toolTurn ? actions[seq] : undefined
      if (toolTurn) {
        assert.ok(seq <= actions.length, 'Unexpected extra model request')
        if (seq === actions.length) {
          if ([GOALS[1], GOALS[2], GOALS[8]].includes(phase)) assert.match(last, /Wait completed/u)
          if (phase === GOALS[3]) assert.match(last, /uploads.*blocked|blocked.*uploads/iu)
          if (phase === GOALS[4]) assert.match(last, /not approved|rejected|denied/iu)
          if ([GOALS[5], GOALS[6]].includes(phase)) assert.match(last, /drop target|observe the page again|control changed/iu)
          if (phase === GOALS[7]) assert.match(last, /The user took over this Browser/u)
        }
        if (action) assert.ok(data.tools.some(tool => tool.function?.name === action[0]), action[0])
        turns.set(phase, seq + 1)
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'native-drop', model: data.model,
        object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n')
      if (action) {
        const id = 'drop-' + phase + '-' + seq
        if (action[0] === 'browser_drop') issuedDrops.set(id, ![GOALS[1], GOALS[2], GOALS[8]].includes(phase))
        send({ role: 'assistant', tool_calls: [{ index: 0, id, type: 'function',
          function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null); send({}, 'tool_calls')
      } else {
        send({ role: 'assistant', content: toolTurn ? phase === GOALS[0] ? 'Drop tab ready' : phase + ' finished' : 'Drop fixture' }, null); send({}, 'stop')
      }
      response.end('data: [DONE]\n\n')
    } catch (error) {
      failure ??= error
      response.writeHead(500).end(String(error))
    }
  })
  return { server, check, get dropResults() { return new Map(observedDrops) }, get failure() { return failure },
    close() { closed = true; for (const control of controls) control.response.end(); controls.clear(); server.closeAllConnections(); return new Promise(resolve => server.close(resolve)) },
  }
}
