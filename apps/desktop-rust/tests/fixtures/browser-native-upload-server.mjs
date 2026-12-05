// Shared scripted model and exact-byte server for native Windows and WSL-hosted uploads.
import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { createServer } from 'node:http'

export function uploadFixture({ path, stalePath, contents, afterFirstSelection, afterFirstDelivery }) {
  const selected = []
  const calls = []
  const received = []
  let oldIndex
  let currentIndex
  let returnedIndex
  let failure
  let replacedSource = false
  let restoredSource = false

  const server = createServer(async (request, response) => {
    try {
      if (request.method === 'GET' && request.url === '/upload-manifest') {
        const origin = request.headers.origin
        if (/^http:\/\/127\.0\.0\.1:\d{1,5}$/u.test(origin ?? '')) {
          response.setHeader('Access-Control-Allow-Origin', origin)
        }
        response.setHeader('Vary', 'Origin')
        response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ path, stalePath }))
        return
      }
      if (request.method === 'GET' && request.url === '/upload/idle') {
        response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ pending: false }))
        return
      }
      if (request.method === 'GET' && request.url.startsWith('/upload-fixture')) {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
          '<!doctype html><title>Upload fixture</title>'
          + '<input id="file" type="file" hidden aria-label="Delivery document">'
          + '<button id="submit">Send upload</button><output id="receipt">Pending</output>'
          + '<script>const file=document.getElementById("file");'
          + 'file.addEventListener("change",()=>fetch("/selection",{method:"POST",body:file.files[0]?.name??""}));'
          + 'document.getElementById("submit").onclick=async()=>{'
          + 'const result=await fetch("/upload",{method:"POST",body:file.files[0]});'
          + 'document.getElementById("receipt").textContent=await result.text();}</script>',
        )
        return
      }
      if (request.method === 'POST' && request.url === '/selection') {
        const filename = Buffer.concat(await Array.fromAsync(request)).toString()
        selected.push(filename)
        assert.notEqual(filename, 'revoked fixture.txt', 'A revoked approval selected the old file')
        response.writeHead(204).end()
        return
      }
      if (request.method === 'POST' && request.url === '/upload') {
        const body = Buffer.concat(await Array.fromAsync(request))
        assert.deepEqual(body, contents)
        received.push(body)
        if (received.length === 1 && afterFirstDelivery) { await afterFirstDelivery(); restoredSource = true }
        response.writeHead(200, { 'Content-Type': 'text/plain' }).end('Upload delivered')
        return
      }
      if (request.method !== 'POST' || !request.url.endsWith('/chat/completions')) {
        response.writeHead(404).end()
        return
      }
      const body = JSON.parse((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
      const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const seq = calls.length
      const result = JSON.stringify(body.messages?.findLast(message => message.role === 'tool'))
      const url = 'http://127.0.0.1:' + server.address().port + '/upload-fixture'
      if (toolTurn && seq === 3 && afterFirstSelection) {
        assert.match(result, /Selected approved fixture.txt through input/u)
        await afterFirstSelection()
        replacedSource = true
      }
      if (toolTurn && [2, 11, 19].includes(seq)) {
        const match = /\[(\d+)\]<input> Delivery document/u.exec(result)
        assert.ok(match, result)
        if (seq === 2) oldIndex = Number(match[1])
        else if (seq === 11) currentIndex = Number(match[1])
        else returnedIndex = Number(match[1])
      }
      const actions = [
        ['browser_navigate', { url }],
        ['browser_snapshot', {}],
        ['browser_upload_file', { index: oldIndex, path }],
        ['browser_click', { target: '#submit' }],
        ['browser_wait_for', { text: 'Upload delivered', time: 6 }],
        ['browser_navigate', { url: url + '?new-document' }],
        ['browser_upload_file', { index: oldIndex, path }],
        undefined,
        ['browser_upload_file', { index: oldIndex, path }],
        undefined,
        ['browser_snapshot', {}],
        ['browser_upload_file', { index: currentIndex, path }],
        ['browser_click', { target: '#submit' }],
        ['browser_wait_for', { text: 'Upload delivered', time: 6 }],
        undefined,
        ['browser_upload_file', { index: currentIndex, path }],
        undefined,
        ['browser_navigate', { url: url + '?takeover' }],
        ['browser_snapshot', {}],
        ['browser_upload_file', { index: returnedIndex, path: stalePath }],
        undefined,
        ['browser_upload_file', { index: returnedIndex, path }],
        ['browser_click', { target: '#submit' }],
        ['browser_wait_for', { text: 'Upload delivered', time: 6 }],
        undefined,
      ]
      const action = toolTurn ? actions[seq] : undefined
      if (toolTurn) {
        if ([5, 14, 24].includes(seq)) assert.match(result, /Wait completed/)
        if (seq === 20) assert.match(result, /upload target or tab control changed/i)
        if (seq === 7) assert.match(result, /current file input|Observe the page again|upload document changed/i)
        if (seq === 9) assert.match(result, /uploads is blocked by Browser permissions/i)
        if (seq === 16) assert.match(result, /uploads was not approved|denied|reject/i)
        if (action) assert.ok(body.tools.some(tool => tool.function?.name === action[0]), action[0])
        calls.push(action?.[0] ?? 'done')
      }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
        id: 'native-upload', model: body.model, object: 'chat.completion.chunk', created: 0,
        choices: [{ index: 0, delta, finish_reason }],
      }) + '\n\n')
      if (action) {
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'upload-' + seq, type: 'function',
          function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
        send({}, 'tool_calls')
      } else {
        const text = seq === 9 ? 'Hydra upload blocked' : seq === 14 ? 'Hydra upload allowed'
          : seq === 16 ? 'Hydra upload rejected' : seq === 20 ? 'Hydra upload revoked'
            : seq === 24 ? 'Hydra upload resumed' : 'Hydra upload fixture finished'
        send({ role: 'assistant', content: toolTurn ? text : 'Upload fixture' }, null)
        send({}, 'stop')
      }
      response.end('data: [DONE]\n\n')
    } catch (error) {
      failure ??= error
      response.writeHead(500).end(String(error))
    }
  })
  return {
    server,
    check() {
      if (failure) throw failure
      assert.equal(calls.length, 25)
      assert.equal(received.length, 3)
      assert.deepEqual(selected, Array(3).fill('approved fixture.txt'))
      if (afterFirstSelection) assert.ok(replacedSource && restoredSource, 'The deferred upload must survive source replacement')
      return { approvedPath: path, approvedSha256: createHash('sha256').update(contents).digest('hex'),
        uploads: received.length, selections: selected.length, toolTurns: calls.length,
        receivedSha256: received.map(bytes => createHash('sha256').update(bytes).digest('hex')),
        ...(afterFirstSelection ? { deferredSourceReplacementVerified: replacedSource && restoredSource } : {}) }
    },
    close() {
      server.closeAllConnections()
      return new Promise(resolve => server.close(resolve))
    },
  }
}
