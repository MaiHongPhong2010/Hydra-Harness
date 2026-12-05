// Bounded loopback pages and scripted model used by the real WebView2 ownership smoke.
import assert from 'node:assert/strict'
import { createServer } from 'node:http'

export function ownershipFixture() {
  const turns = new Map()
  const receipts = []
  const agentTabs = {}
  let dragIndexes
  let bindings
  let verified = false
  let foregroundVerified = false
  let failure
  let held
  let holdTimer
  let acknowledged = false
  const json = (response, value) => response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value))
  const server = createServer(async (request, response) => {
    response.setHeader('Access-Control-Allow-Origin', '*')
    try {
      let text = ''
      for await (const chunk of request) text += chunk.toString()
      const data = text ? JSON.parse(text) : undefined
      const path = new URL(request.url, 'http://127.0.0.1').pathname
      if (request.method === 'GET' && /^\/ownership\/(alpha|alpha-extra|alpha-spare|beta|personal-alpha|personal-beta)$/u.test(path)) {
        response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
          '<!doctype html><title>' + path.slice(11) + ' ownership fixture</title>'
          + '<input id="value" aria-label="Ownership value"><button id="apply">Apply</button>'
          + '<button id="hold">Hold native click</button><output id="result">Pending</output>'
          + '<p><button id="hover">Hover receipt</button><button id="drag-start">Drag start</button>'
          + '<button id="drag-end" style="margin-left:100px">Drag end</button></p>'
          + '<div id="editor" contenteditable="true" aria-label="Editable draft">old draft</div><script>'
          + 'const value=document.getElementById("value"),result=document.getElementById("result");'
          + 'const record=(event,trusted,text=value.value)=>fetch("/ownership/receipt",{method:"POST",body:JSON.stringify({path:location.pathname,event,value:text,trusted})});'
          + 'value.oninput=()=>void record("input");'
          + 'const editor=document.getElementById("editor");'
          + 'editor.oninput=event=>void record("editor",event.isTrusted,editor.textContent);'
          + 'value.onkeydown=event=>{if(event.key==="Enter")void record("key",event.isTrusted)};'
          + 'document.getElementById("hover").onpointerover=event=>void record("hover",event.isTrusted);'
          + 'let dragging=false;document.getElementById("drag-start").onpointerdown=event=>{dragging=event.isTrusted};'
          + 'document.getElementById("drag-end").onpointerup=event=>{if(dragging)void record("drag",event.isTrusted)};'
          + 'document.getElementById("apply").onclick=event=>{result.textContent=value.value;void record("apply",event.isTrusted)};'
          // The server receipt establishes that Chromium is executing the assigned document's click handler.
          + 'document.getElementById("hold").onclick=()=>{const x=new XMLHttpRequest();x.open("GET","/ownership/hold/alpha?source="+encodeURIComponent(location.pathname),false);x.send();result.textContent="Released"};'
          + '</script>',
        )
        return
      }
      if (path === '/ownership/receipt') {
        assert.ok(/^\/ownership\/(alpha|alpha-extra|alpha-spare|beta|personal-alpha|personal-beta)$/u.test(data.path))
        if (data.event === 'apply') assert.equal(data.trusted, true, 'Apply must receive trusted browser input')
        receipts.push(data)
        json(response, {})
        return
      }
      if (path === '/ownership/register') {
        assert.equal(bindings, undefined)
        assert.ok(Number.isInteger(data.alpha) && Number.isInteger(data.beta))
        assert.ok(data.alphaSession && data.betaSession && data.alphaSession !== data.betaSession)
        bindings = data
        json(response, {})
        return
      }
      if (path === '/ownership/register-tabs') {
        assert.ok(bindings)
        for (const [name, id] of Object.entries(data)) {
          assert.ok(['alphaExtra', 'alphaSpare'].includes(name))
          assert.ok(Number.isInteger(id) && id > 0 && id !== bindings.alpha && id !== bindings.beta)
          assert.equal(agentTabs[name], undefined)
          assert.ok(!Object.values(agentTabs).includes(id))
          agentTabs[name] = id
        }
        json(response, {})
        return
      }
      if (path === '/ownership/foreground-verified') {
        assert.ok(agentTabs.alphaExtra && agentTabs.alphaSpare)
        assert.deepEqual(data, { initialReveal: true, personalPreserved: true, followedAgent: true, notifications: true })
        foregroundVerified = true
        json(response, {})
        return
      }
      if (path === '/ownership/hold/alpha') {
        assert.equal(new URL(request.url, 'http://127.0.0.1').searchParams.get('source'), '/ownership/alpha')
        assert.equal(held, undefined)
        held = response
        holdTimer = setTimeout(() => {
          failure ??= new Error('Native click hold expired before takeover and independent work completed')
          response.writeHead(504).end()
          held = undefined
        }, 15_000)
        return
      }
      if (path === '/ownership/hold-state') { json(response, { pending: held !== undefined }); return }
      if (path === '/ownership/takeover-ack') {
        assert.ok(held, 'Takeover must acknowledge while the real page handler is still held')
        assert.equal(data.tab, bindings.alpha)
        acknowledged = true
        json(response, {})
        return
      }
      if (path === '/ownership/release') {
        assert.ok(held && acknowledged)
        assert.ok(receipts.some(row => row.path === '/ownership/beta' && row.event === 'apply' && row.value === 'BETA independent'))
        clearTimeout(holdTimer)
        held.writeHead(200).end('Released')
        held = undefined
        json(response, {})
        return
      }
      if (path === '/ownership/verified') {
        assert.deepEqual(data, bindings)
        assert.equal(acknowledged, true)
        assert.equal(held, undefined)
        verified = true
        json(response, {})
        return
      }
      if (request.method !== 'POST' || !path.endsWith('/chat/completions')) {
        response.writeHead(404).end()
        return
      }
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = data.messages.filter(message => message.role === 'user')
        .map(message => JSON.stringify(message.content)).findLast(content => /OWNERSHIP (ALPHA|BETA) /u.test(content))
      const task = /OWNERSHIP (ALPHA|BETA) (setup|background|opened|spare|selected|following|pending|independent|paused|resumed)/u.exec(goal ?? '')
      if (toolTurn) assert.ok(task, 'The model request must retain its own conversation goal')
      const [, role, phase] = task ?? ['', 'TITLE', 'title']
      const key = role + ' ' + phase
      const seq = turns.get(key) ?? 0
      const base = 'http://127.0.0.1:' + server.address().port
      const own = role.toLowerCase()
      const tab_id = bindings?.[own]
      if (toolTurn && phase !== 'setup') assert.ok(Number.isInteger(tab_id))
      if (toolTurn && ['selected', 'following'].includes(phase)) assert.ok(agentTabs.alphaExtra && agentTabs.alphaSpare)
      const typed = value => ['browser_type', { target: '#value', text: role + ' ' + value, ...(tab_id === undefined ? {} : { tab_id }) }]
      const clicked = target => ['browser_click', { target, ...(tab_id === undefined ? {} : { tab_id }) }]
      const unpinnedType = value => ['browser_type', { target: '#value', text: 'ALPHA ' + value }]
      const unpinnedClick = ['browser_click', { target: '#apply' }]
      if (toolTurn && phase === 'opened' && seq === 3) {
        const output = data.messages.findLast(message => message.role === 'tool').content
        const start = /\[(\d+)\]<button> Drag start/u.exec(output)
        const end = /\[(\d+)\]<button> Drag end/u.exec(output)
        assert.ok(start && end, output)
        dragIndexes = { start_index: Number(start[1]), end_index: Number(end[1]) }
      }
      const actions = phase === 'setup' ? [
        ['browser_navigate', { url: base + '/ownership/' + own }],
        ['browser_wait_for', { text: 'Hold native click', time: 8 }],
        typed('setup'), clicked('#apply'),
      ] : phase === 'pending' ? [typed('pending'), clicked('#hold'), typed('forbidden')]
        : phase === 'paused' ? [typed('forbidden')]
        : phase === 'opened' ? [
          ['browser_open_tab', { url: base + '/ownership/alpha-extra' }],
          ['browser_wait_for', { text: 'Hold native click', time: 8 }],
          ['browser_snapshot', {}],
          ['browser_type', { target: '#editor', text: 'ALPHA rich draft' }],
          ['browser_hover', { target: '#hover' }], unpinnedType('opened'),
          ['browser_press', { key: 'Enter' }], ['browser_drag', dragIndexes], unpinnedClick,
        ] : phase === 'spare' ? [
          ['browser_open_tab', { url: base + '/ownership/alpha-spare' }],
          ['browser_wait_for', { text: 'Hold native click', time: 8 }],
        ] : phase === 'selected' ? [
          ['browser_switch_tab', { tab_id: agentTabs.alphaExtra }], unpinnedType('switched'), unpinnedClick,
          ['browser_close_tab', { tab_id: agentTabs.alphaSpare }], unpinnedType('retained'), unpinnedClick,
        ] : phase === 'following' ? [
          ['browser_switch_tab', { tab_id: bindings.alpha }], unpinnedType('following'), unpinnedClick,
          ['browser_close_tab', { tab_id: agentTabs.alphaExtra }],
        ] : phase === 'background' && role === 'ALPHA' ? [
          ['browser_switch_tab', { tab_id: bindings.alpha }], typed('background'), clicked('#apply'),
        ]
        : [typed(phase), clicked('#apply')]
      if (toolTurn && seq > 0) {
        const result = JSON.stringify(data.messages.findLast(message => message.role === 'tool'))
        assert.ok(result)
        if (phase === 'paused' || phase === 'pending' && seq === 3) {
          assert.match(result, /The user took over this Browser/u)
        } else if (phase === 'pending' && seq === 2) {
          assert.match(result, /cancel|took over|revoked|stopped|aborted/iu)
        } else if (['setup', 'opened', 'spare'].includes(phase) && seq === 1) {
          assert.match(result, /Navigated|Opened a tab/u)
          assert.doesNotMatch(result, new RegExp('/ownership/' + (own === 'alpha' ? 'beta' : 'alpha'), 'u'))
        } else {
          assert.match(result, new RegExp('/ownership/' + own, 'u'))
          assert.doesNotMatch(result, new RegExp('/ownership/' + (own === 'alpha' ? 'beta' : 'alpha'), 'u'))
          if (['opened', 'selected'].includes(phase)) assert.match(result, /\/ownership\/alpha-extra/u)
          if (phase === 'spare') assert.match(result, /\/ownership\/alpha-spare/u)
        }
      }
      const action = toolTurn ? actions[seq] : undefined
      if (action) assert.ok(data.tools.some(tool => tool.function?.name === action[0]), action[0])
      if (toolTurn) turns.set(key, seq + 1)
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
        id: 'ownership-fixture', model: data.model, object: 'chat.completion.chunk', created: 0,
        choices: [{ index: 0, delta, finish_reason }],
      }) + '\n\n')
      if (action) {
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'ownership-' + role + '-' + phase + '-' + seq,
          type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
        send({}, 'tool_calls')
      } else {
        send({ role: 'assistant', content: toolTurn ? 'Ownership ' + key + ' complete' : 'Ownership fixture' }, null)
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
      assert.ok(foregroundVerified, 'Native Agent tab management must preserve personal selection and logical targets')
      assert.ok(verified, 'The native shell must confirm both source tabs after returning control: '
        + JSON.stringify({ turns: Object.fromEntries(turns), registered: Boolean(bindings), acknowledged, receipts }))
      assert.deepEqual(Object.fromEntries(turns), {
        'ALPHA setup': 5, 'BETA setup': 5, 'ALPHA background': 4, 'BETA background': 3,
        'ALPHA opened': 10, 'ALPHA spare': 3, 'ALPHA selected': 7, 'ALPHA following': 5,
        'ALPHA pending': 4, 'BETA independent': 3, 'ALPHA paused': 2, 'ALPHA resumed': 3,
      })
      assert.ok(receipts.some(row => row.path === '/ownership/alpha-extra' && row.event === 'editor'
        && row.value === 'ALPHA rich draft' && row.trusted), 'The background editor must receive trusted text input')
      const extras = receipts.filter(row => row.path === '/ownership/alpha-extra' && ['hover','key','drag'].includes(row.event))
      assert.deepEqual([...new Set(extras.filter(row => row.trusted).map(row => row.event))].sort(), ['drag','hover','key'])
      const applied = receipts.filter(row => row.event === 'apply').map(row => [row.path, row.value])
      assert.deepEqual(applied.sort(), [
        ['/ownership/alpha', 'ALPHA setup'], ['/ownership/beta', 'BETA setup'],
        ['/ownership/alpha', 'ALPHA background'], ['/ownership/beta', 'BETA background'],
        ['/ownership/alpha-extra', 'ALPHA opened'], ['/ownership/alpha-extra', 'ALPHA switched'],
        ['/ownership/alpha-extra', 'ALPHA retained'], ['/ownership/alpha', 'ALPHA following'],
        ['/ownership/beta', 'BETA independent'], ['/ownership/alpha', 'ALPHA resumed'],
      ].sort())
      assert.ok(receipts.every(row => !row.path.includes('personal') && !row.value.includes('forbidden')))
    },
    close() {
      clearTimeout(holdTimer)
      held?.end()
      server.closeAllConnections()
      return new Promise(resolve => server.close(resolve))
    },
  }
}
