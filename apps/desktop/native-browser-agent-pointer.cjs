'use strict'

const assert = require('node:assert/strict')

/** Authored loopback pages record native browser events without Windows input or a visual overlay. */
function agentPointerFixture(user) {
  const page = user ? 'user' : 'agent'
  return `<!doctype html><title>${user ? 'User tab' : 'Agent pointer fixture'}</title>
    <button id="agent-pointer">Agent button</button>
    <input id="agent-entry" aria-label="Agent entry">
    <p id="agent-drag" style="width:max-content;font:18px/28px Consolas,monospace">ALPHA BETA GAMMA</p>
    <button id="agent-late">Arm late condition</button><p id="late-result"></p>
    <script>
      const events=[];
      let sequence=0, overflow=false, armed=false, lastReceiptError='', inflightResult='';
      const publish=()=>fetch('/agent-input-receipt', {method:'POST', headers:{'Content-Type':'application/json'},
        body:JSON.stringify({page:${JSON.stringify(page)},sequence:++sequence,overflow,events,
          lateArmed:armed,lateMarker:document.getElementById('late-result').textContent,lastReceiptError,inflightResult})})
        .then(response=>response.json()).then(reply=>{
          if(armed && reply.release) document.getElementById('late-result').textContent='Late condition fulfilled';
        },error=>{lastReceiptError=error.name;});
      document.getElementById('agent-late').onclick=()=>{
        armed=true;inflightResult='pending';
        void fetch('/agent-input-inflight').then(()=>{inflightResult='completed';},error=>{inflightResult=error.name;});
        void publish();
      };
      for(const type of ['pointermove','pointerdown','pointerup','click','auxclick','contextmenu','keydown','keyup','input']) {
        document.addEventListener(type,event=>{
          if(events.length===256) { overflow=true; return; }
          events.push({type,trusted:event.isTrusted,target:event.target.id,key:event.key??'',
            value:event.target instanceof HTMLInputElement?event.target.value:''});
          if(${JSON.stringify(user)}) document.title='Unexpected input on user tab';
          void publish();
        },true);
      }
      void publish();
      setInterval(publish,100);
    </script>`
}

/** Serves pages and bounded page receipts; later heartbeats cannot be overwritten by older requests. */
async function serveAgentPointer(request, response, pages, gate) {
  if (request.method === 'GET' && request.url === '/agent-input-inflight') {
    assert.equal(gate.pending, undefined, 'The in-flight page request was repeated')
    gate.pending = response
    response.once('close', () => {
      gate.inflight = { path: request.url, responseDestroyed: response.destroyed, writableFinished: response.writableFinished }
      gate.pending = undefined
    })
    return
  }
  if (request.method === 'POST' && request.url === '/agent-input-receipt') {
    let body = ''
    for await (const chunk of request) {
      body += chunk
      if (body.length > 128 * 1024) throw new Error('Agent input page receipt exceeded its limit')
    }
    const receipt = JSON.parse(body)
    assert.ok(['agent', 'user'].includes(receipt.page))
    assert.ok(Number.isSafeInteger(receipt.sequence) && receipt.sequence > 0)
    assert.ok(Array.isArray(receipt.events) && receipt.events.length <= 256)
    if ((pages.get(receipt.page)?.sequence ?? 0) < receipt.sequence) pages.set(receipt.page, receipt)
    response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify({ release: gate.released === true }))
    return
  }
  response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
    .end(agentPointerFixture(request.url === '/user-tab'))
}

const revokedError = /closed|cancel|disconnect|embedded browser exited|no longer owns/iu
const staleError = /observe.*gesture|expired|stale/iu

async function rejected(call, pattern) {
  let result
  try {
    result = await call
  } catch (error) {
    assert.match(error.message, pattern)
    return error.message
  }
  assert.fail(`A revoked Browser action completed: ${JSON.stringify(result)}`)
}

/** Rejects wrong-tab input, missing native events, retained authority and incomplete recovery. */
function validateAgentPointerEvidence(evidence) {
  const { assignedTabId, userTabId, inventories, pages, revoked } = evidence
  assert.ok(Number.isSafeInteger(assignedTabId) && Number.isSafeInteger(userTabId))
  assert.notEqual(assignedTabId, userTabId)
  assert.deepEqual(inventories.map(state => state.phase), ['assigned', 'background-input', 'successor', 'recovered'])
  for (const state of inventories) {
    assert.equal(state.tabId, assignedTabId)
    assert.equal(state.activeTabId, userTabId)
    assert.deepEqual(state.controlled, [assignedTabId])
  }
  assert.equal(pages.agent.page, 'agent')
  assert.equal(pages.user.page, 'user')
  assert.equal(pages.agent.overflow, false)
  assert.equal(pages.user.overflow, false)
  assert.deepEqual(pages.user.events, [], 'The selected user tab received agent input')
  const native = (type, target, extra = () => true) => pages.agent.events.some(event =>
    event.trusted === true && event.type === type && event.target === target && extra(event))
  assert.ok(native('pointermove', 'agent-pointer'), 'Missing trusted hover on the assigned tab')
  assert.ok(native('click', 'agent-pointer'), 'Missing trusted click on the assigned tab')
  assert.ok(native('click', 'agent-late'), 'Missing trusted action that arms the late condition')
  assert.ok(native('contextmenu', 'agent-pointer'), 'Missing trusted context menu on the assigned tab')
  assert.ok(native('input', 'agent-entry', event => event.value === 'abc'), 'Missing trusted insertion')
  assert.ok(native('keydown', 'agent-entry', event => event.key === 'Backspace'), 'Missing trusted deletion key')
  assert.ok(native('input', 'agent-entry', event => event.value === 'ab'), 'Missing trusted deletion')
  assert.ok(native('input', 'agent-entry', event => event.value === 'Recovered'), 'Missing successor edit')
  assert.equal(evidence.selection.selectedText, 'ALPHA BETA GAMMA')
  assert.match(revoked.pending, revokedError)
  assert.match(revoked.oldClient, revokedError)
  assert.match(revoked.oldIndex, staleError)
  assert.equal(evidence.lateCompletion.beforeMarker, '')
  assert.equal(evidence.lateCompletion.stoppedStatus.running, false)
  assert.equal(evidence.lateCompletion.afterMarker, 'Late condition fulfilled')
  assert.equal(evidence.lateCompletion.tabId, assignedTabId)
  assert.equal(evidence.lateCompletion.activeTabId, userTabId)
  assert.equal(evidence.lateCompletion.inflight.path, '/agent-input-inflight')
  assert.equal(evidence.lateCompletion.inflight.responseDestroyed, true)
  assert.equal(evidence.lateCompletion.inflight.writableFinished, false)
  assert.deepEqual(evidence.lateCompletion.beforeFetch, { responseDestroyed: false, writableFinished: false })
  assert.equal(evidence.pages.agent.inflightResult, 'TypeError')
}

/** Exercises the real assigned-tab input route, revocation and a fresh controller on the same page. */
async function verifyAgentPointer({ launch, browserPanel, url, pages, gate, waitFor, readBox }) {
  const tabId = (await browserPanel('lab-tabs')).activeTabId
  assert.ok(Number.isSafeInteger(tabId))
  const child = await launch()
  let successor
  const inventories = []
  try {
    assert.equal(await child.call('lab_claim_tab', { tabId }), tabId)
    await browserPanel('lab-new-tab')
    const userUrl = new URL('/user-tab', url).href
    const { tabId: userTabId } = await browserPanel('open-url', { url: userUrl })
    assert.notEqual(userTabId, tabId)
    await waitFor(async () => (await browserPanel('lab-tabs')).tabs.some(tab =>
      tab.id === userTabId && tab.url === userUrl && tab.title === 'User tab' && !tab.loading), 'The visible user tab did not finish loading')
    await waitFor(() => pages.get('user'), 'The selected user tab did not publish its input receipt')
    const inventory = async (browser, phase) => {
      const state = await browser.call('get_browser_state', { inventoryOnly: true })
      const entry = { phase, tabId: state.tabId, activeTabId: state.activeTabId,
        controlled: state.tabs.filter(tab => tab.controlled).map(tab => tab.id) }
      assert.equal(entry.tabId, tabId)
      assert.equal(entry.activeTabId, userTabId)
      assert.deepEqual(entry.controlled, [tabId])
      inventories.push(entry)
    }
    await inventory(child, 'assigned')
    assert.equal((await child.call('hover_element', { target: '#agent-pointer' })).success, true)
    assert.equal((await child.call('click_element', { target: '#agent-pointer' })).success, true)
    assert.equal((await child.call('fill_fields', { fields: [{ target: '#agent-entry', text: 'abc' }] })).success, true)
    assert.equal((await child.call('press', { key: 'Backspace' })).success, true)
    const line = await child.call('get_browser_state', { snapshot: { target: '#agent-drag', depth: 0, boxes: true } })
    const { x, y, width, height } = readBox(line.content, 'agent selection')
    const selection = await child.call('select_text', { startX: x + 1, startY: y + height / 2,
      endX: x + width - 1, endY: y + height / 2 })
    assert.equal(selection.selectedText, 'ALPHA BETA GAMMA')
    await inventory(child, 'background-input')
    await browserPanel('lab-select-tab', { tabId })
    const button = await child.call('get_browser_state', { snapshot: { target: '#agent-pointer', depth: 0, boxes: true } })
    const hit = readBox(button.content, 'agent button')
    assert.equal((await child.call('click_at', { x: hit.x + hit.width / 2, y: hit.y + hit.height / 2, button: 'right' })).success, true)
    await browserPanel('lab-select-tab', { tabId: userTabId })
    const observed = await child.call('get_browser_state', {})
    const oldIndex = Number(/^\[(\d+)\] Agent button$/mu.exec(observed.content)?.[1])
    assert.ok(Number.isSafeInteger(oldIndex), 'The assigned tab did not publish its button reference')
    let settled
    const pending = child.call('lab_wait_for', { seconds: 9, text: 'Late condition fulfilled' })
      .then(value => { settled = { value }; return settled }, error => { settled = { error: error.message }; return settled })
    assert.equal((await child.call('click_element', { target: '#agent-late' })).success, true)
    await waitFor(() => gate.pending && pages.get('agent')?.lateArmed === true, 'The assigned page did not arm its late condition')
    await child.call('get_browser_state', { metadataOnly: true })
    assert.equal(settled, undefined, 'The conditional wait did not remain pending before takeover')
    const beforeMarker = pages.get('agent').lateMarker
    assert.equal(beforeMarker, '')
    assert.equal(gate.inflight, undefined)
    const beforeFetch = { responseDestroyed: gate.pending.destroyed, writableFinished: gate.pending.writableFinished }
    await browserPanel('lab-stop')
    const cancelled = await pending
    assert.match(cancelled.error ?? '', revokedError)
    const oldClient = await rejected(child.call('click_element', { index: oldIndex }), revokedError)
    const stoppedStatus = await browserPanel('lab-status')
    assert.equal(stoppedStatus.running, false)
    assert.equal((await browserPanel('lab-tabs')).activeTabId, userTabId)
    await waitFor(() => gate.inflight, 'Takeover did not close the already-started page fetch')
    gate.released = true
    successor = await launch()
    assert.equal(await successor.call('lab_claim_tab', { tabId }), tabId)
    const oldReference = await rejected(successor.call('click_element', { index: oldIndex }), staleError)
    await inventory(successor, 'successor')
    const late = await waitFor(async () => {
      const state = await successor.call('get_browser_state', {})
      return state.content?.includes('Late condition fulfilled') && state
    }, 'The fulfilled late condition did not reach the fresh controller')
    assert.equal((await successor.call('fill_fields', { fields: [{ target: '#agent-entry', text: 'Recovered' }] })).success, true)
    assert.equal((await successor.call('click_element', { target: '#agent-pointer' })).success, true)
    const sequence = { agent: pages.get('agent')?.sequence ?? 0, user: pages.get('user').sequence }
    await waitFor(() => ['agent', 'user'].every(page => pages.get(page)?.sequence > sequence[page]),
      'The pages did not publish fresh input receipts after recovery')
    await inventory(successor, 'recovered')
    const evidence = { assignedTabId: tabId, userTabId, inventories, selection, oldIndex,
      pages: Object.fromEntries(pages), revoked: { pending: cancelled.error, oldClient, oldIndex: oldReference },
      lateCompletion: { beforeMarker, beforeFetch, stoppedStatus, afterMarker: pages.get('agent').lateMarker,
        tabId: late.tabId, activeTabId: late.activeTabId, inflight: gate.inflight } }
    validateAgentPointerEvidence(evidence)
    return { agentPointer: evidence }
  } finally {
    if (gate.pending) gate.pending.destroy()
    if (successor) await successor.close()
    await child.close()
  }
}

module.exports = { agentPointerFixture, serveAgentPointer, verifyAgentPointer, validateAgentPointerEvidence }
