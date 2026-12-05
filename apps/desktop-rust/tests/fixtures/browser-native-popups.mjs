// Owned loopback evidence for background and taken-over incognito popup tabs.
import assert from 'node:assert/strict'
import { setTimeout as delay } from 'node:timers/promises'
import { createServer } from 'node:http'
import { once } from 'node:events'
import { popupApproval } from './browser-native-popup-approval.mjs'

export function parsePopupTabs(content) {
  if (content === '') return []
  const tabs = content.split('\n').map(line => {
    const match = /^\[(\d+)\] (?:(\(active\)) )?(.*?) — (.*?) \((loading|complete)\)$/u.exec(line)
    assert.ok(match, 'Expected the model-visible browser_tabs line format')
    return { id: Number(match[1]), active: match[2] !== undefined, title: match[3], url: match[4], status: match[5] }
  })
  assert.equal(new Set(tabs.map(tab => tab.id)).size, tabs.length)
  assert.equal(tabs.filter(tab => tab.active).length, 1)
  return tabs
}

export function popupFixture({ policy = false } = {}) {
  let source, clickChild, keyChild, clickMessage, keyboardMessage, selected = false, manual = false, personalChecked = false
  let lastTabs
  const visits = [], childInputs = [], sourceInputs = [], rendered = new Set()
  let foreignRequests = 0
  const approvals = policy ? popupApproval() : undefined
  const explicitVisits = [], foreignObservedRequests = []
  let foreignFailure, explicitChild
  const foreign = createServer(async (request, response) => {
    try {
      assert.ok(foreignObservedRequests.length < 32)
      const observed = { method: request.method, path: request.url,
        explicitApprovalAccepted: false }
      foreignObservedRequests.push(observed)
      if (policy && request.url === '/popup-explicit') {
        const authorization = await approvals.authorizedRequest()
        assert.equal(request.method, 'GET')
        assert.equal(authorization.url, 'http://127.0.0.1:' + foreign.address().port + request.url)
        Object.assign(observed, { explicitApprovalAccepted: true, approvalId: authorization.approvalId,
          callId: authorization.callId, url: authorization.url })
        assert.equal(request.headers.cookie?.split(';').map(value => value.trim()).find(value => value.startsWith('popup-scope=')), 'popup-scope=agent')
        explicitVisits.push(request.url)
        response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Explicit foreign page</title>'
          + '<link rel="icon" href="data:image/svg+xml,%3Csvg%20xmlns=%22http://www.w3.org/2000/svg%22%20width=%221%22%20height=%221%22/%3E">'
          + '<p>Explicit foreign page ready</p>')
      } else { foreignRequests++; response.writeHead(200).end('Foreign popup fixture') }
    } catch (error) { foreignFailure = error; response.writeHead(500).end('Foreign popup fixture rejected its request') }
  })
  const cors = { shellOrigin: undefined, requests: [] }
  const shellRoutes = new Set(['/popup/stage', '/popup/selected', '/popup/rendered', '/popup/manual-proof'])
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const cookie = request => request.headers.cookie?.split(';').map(value => value.trim()).find(value => value.startsWith('popup-scope='))
  return {
    async start() { foreign.listen(0, '127.0.0.1'); await once(foreign, 'listening') },
    async close() { approvals?.close(); foreign.closeAllConnections(); if (foreign.listening) await new Promise(resolve => foreign.close(resolve)) },
    foreignBase() { return 'http://127.0.0.1:' + foreign.address().port + '/' },
    failed(step) { return policy && step === 12 },
    headers(request, personal) {
      if (personal && request.url.includes('popup-check')) {
        assert.equal(cookie(request), 'popup-scope=personal', 'An Agent popup changed the personal profile cookie')
        personalChecked = true
      }
      if (!personal) assert.notEqual(cookie(request), 'popup-scope=personal', 'Agent navigation entered the personal profile')
      return { 'set-cookie': `popup-scope=${personal ? 'personal' : 'agent'}; Path=/; HttpOnly; SameSite=Lax` }
    },
    controls(base) {
      const foreignUrl = 'http://127.0.0.1:' + foreign.address().port + '/popup-foreign'
      return '<a id="popup-link" target="_blank" href="/popup-child-click">Click popup</a>'
        + '<a id="key-popup" target="_blank" href="/popup-child-key">Keyboard popup</a>'
        + '<button id="prepare-key-popup" onclick="document.getElementById(\'key-popup\').focus()">Focus popup link</button>'
        + '<a id="blocked-popup" target="_blank" href="' + foreignUrl + '">Foreign popup</a>'
        + '<a id="manual-popup" target="_blank" href="/popup-user-child">User popup</a>'
    },
    script: 'for(const [id,kind,event] of [["popup-link","click","click"],["key-popup","key","keydown"],["manual-popup","user","click"],["blocked-popup","foreign","click"]])'
      + 'document.getElementById(id).addEventListener(event,e=>{if(event!=="keydown"||e.key==="Enter")void fetch("/popup/trusted",{method:"POST",body:JSON.stringify({kind,trusted:e.isTrusted})})});window.open("/popup-auto");',
    async handle(request, response) {
      const path = new URL(request.url, 'http://127.0.0.1').pathname
      if (!path.startsWith('/popup')) return false
      if (shellRoutes.has(path)) {
        const origin = request.headers.origin
        const requestedMethod = request.headers['access-control-request-method']
        const requestedHeaders = request.headers['access-control-request-headers']?.toLowerCase().split(',').map(value => value.trim()) ?? []
        const credentialsAbsent = request.headers.authorization === undefined && request.headers.cookie === undefined
        let url
        try { url = new URL(origin) } catch { /* URL parsing rejects an absent or malformed Origin with TypeError. */ }
        const canonical = url !== undefined && url.origin === origin && url.protocol === 'http:' && url.hostname === '127.0.0.1'
          && url.port !== '' && origin !== 'http://' + request.headers.host
        if (cors.shellOrigin === undefined && path === '/popup/stage' && request.method === 'GET' && canonical && credentialsAbsent) cors.shellOrigin = origin
        const preflight = request.method === 'OPTIONS'
        const allowed = canonical && credentialsAbsent && origin === cors.shellOrigin && (path === '/popup/stage'
          ? request.method === 'GET'
          : request.method === 'POST' && request.headers['content-type'] === 'application/json' || preflight && requestedMethod === 'POST'
            && requestedHeaders.length === 1 && requestedHeaders[0] === 'content-type')
        cors.requests.push({ path, method: request.method, origin, requestedMethod, requestedHeaders,
          contentType: request.headers['content-type'], credentialsAbsent, allowed })
        if (!allowed) { response.writeHead(403).end(); return true }
        response.setHeader('Access-Control-Allow-Origin', cors.shellOrigin)
        response.setHeader('Vary', 'Origin')
        response.setHeader('Cache-Control', 'no-store')
        if (preflight) {
          response.setHeader('Access-Control-Allow-Methods', 'POST')
          response.setHeader('Access-Control-Allow-Headers', 'content-type')
          response.writeHead(204).end(); return true
        }
      }
      if (path === '/popup/stage') {
        const send = error => {
          if (response.writableEnded) return
          if (error) response.writeHead(500).end(String(error))
          else json(response, { source, selectPersonal: source !== undefined && !selected,
            child: keyChild ?? clickChild, personalChecked })
        }
        if (!approvals?.stage(cors.shellOrigin, send)) send()
        return true
      }
      if (path === '/popup/selected') {
        assert.ok(Number.isInteger(source))
        const value = JSON.parse((await Array.fromAsync(request)).join(''))
        assert.equal(value.source, source)
        assert.ok(Number.isInteger(value.personal) && value.personal !== source)
        assert.equal(value.active, value.personal)
        assert.equal(value.renderedSelected, value.personal)
        selected = true; json(response, {}); return true
      }
      if (path === '/popup/rendered') {
        const value = JSON.parse((await Array.fromAsync(request)).join(''))
        assert.ok(Number.isInteger(value.child))
        assert.ok([clickChild, keyChild].includes(value.child))
        assert.equal(value.personalSelected, true)
        assert.equal(value.childRenderedUnselected, true)
        rendered.add(value.child); json(response, {}); return true
      }
      if (path === '/popup/manual-proof') {
        const value = JSON.parse((await Array.fromAsync(request)).join(''))
        assert.equal(value.source, source)
        assert.ok(Number.isInteger(value.child) && value.child !== source)
        assert.deepEqual(value.states, { childInitiallyPaused: true, sourceInitiallyPaused: true,
          childExplicitlyReturned: true, sourceStillPaused: true, sourceSelected: true })
        manual = true; json(response, {}); return true
      }
      if (path === '/popup/trusted') {
        const value = JSON.parse((await Array.fromAsync(request)).join(''))
        assert.ok(['click', 'key', 'user', 'foreign'].includes(value.kind))
        assert.equal(value.trusted, true)
        sourceInputs.push(value.kind); json(response, {}); return true
      }
      if (path === '/popup-child-receipt') {
        const value = JSON.parse((await Array.fromAsync(request)).join(''))
        assert.equal(cookie(request), 'popup-scope=agent')
        assert.equal(value.trusted, true)
        childInputs.push(value); json(response, {}); return true
      }
      visits.push(path)
      assert.ok(['/popup-child-click', '/popup-child-key', '/popup-user-child'].includes(path), 'A refused popup reached HTTP: ' + path)
      assert.equal(cookie(request), 'popup-scope=agent', 'Popup lost its isolated source profile')
      response.writeHead(200, { 'content-type': 'text/html' }).end('<!doctype html><title>Isolated popup</title><p>Popup child ready</p>'
        + '<button id="child-apply">Child receipt</button><script>document.getElementById("child-apply").onclick=e=>void fetch("/popup-child-receipt",{method:"POST",body:JSON.stringify({trusted:e.isTrusted})})</script>')
      return true
    },
    actions() {
      return [
        ['browser_tabs', { action: 'list' }], ['browser_click', { target: '#popup-link' }],
        ['browser_tabs', { action: 'list' }], ['browser_wait_for', { text: 'Popup child ready', time: 3, tab_id: clickChild }],
        ['browser_click', { target: '#child-apply', tab_id: clickChild }], ['browser_close_tab', { tab_id: clickChild }],
        ['browser_click', { target: '#prepare-key-popup' }], ['browser_press', { key: 'Enter' }],
        ['browser_tabs', { action: 'list' }], ['browser_close_tab', { tab_id: keyChild }],
        ['browser_click', { target: '#blocked-popup' }], ['browser_tabs', { action: 'list' }],
        ...(policy ? [
          ['browser_open_tab', { url: this.foreignBase() + 'popup-explicit' }], ['browser_tabs', { action: 'list' }],
          ['browser_open_tab', { url: this.foreignBase() + 'popup-explicit' }], ['browser_tabs', { action: 'list' }],
          ['browser_wait_for', { text: 'Explicit foreign page ready', time: 3, tab_id: explicitChild }],
          ['browser_switch_tab', { tab_id: source }], ['browser_close_tab', { tab_id: explicitChild }], ['browser_tabs', { action: 'list' }],
        ] : []),
      ]
    },
    async before(step) {
      if (policy && (step === 12 || step === 14)) {
        await approvals.arm('agent-fixture-' + (step + 2), this.foreignBase() + 'popup-explicit', step === 12 ? 'rejected' : 'allowed-once')
      }
      if (step === 1) for (let count = 0; count < 40 && !selected; count++) await delay(50)
      if (step === 5 || step === 9) {
        const child = step === 5 ? clickChild : keyChild
        for (let count = 0; count < 40 && !rendered.has(child); count++) await delay(50)
        assert.equal(rendered.has(child), true, 'The background popup was not rendered as an unselected tab')
      }
    },
    observe(step, result) {
      if (step === 0) {
        const tabs = parsePopupTabs(result.content)
        assert.equal(tabs.length, 1)
        assert.equal(tabs[0].active, true); source = tabs[0].id
      }
      if (step === 1) clickMessage = result.content
      if (step === 7) keyboardMessage = result.content
      if (step === 2 || step === 8) {
        const tabs = parsePopupTabs(result.content)
        lastTabs = tabs
        assert.equal(tabs.length, 2, 'Expected a same-origin popup after the trusted Agent input')
        assert.equal(tabs.find(tab => tab.id === source)?.active, true, 'Popup changed the Agent assignment')
        const child = tabs.find(tab => tab.id !== source)
        assert.equal(child.active, false)
        assert.match(step === 2 ? clickMessage : keyboardMessage, new RegExp('Opened background popup tab ' + child.id))
        assert.equal(selected, true, 'The selected personal tab was not established before the popup')
        if (step === 2) clickChild = child.id
        else keyChild = child.id
      }
      if (step === 10) assert.match(result.content, /Popup stayed blocked.*browser_open_tab/u)
      if (step === 11) assert.deepEqual(parsePopupTabs(result.content).map(tab => [tab.id, tab.active]), [[source, true]])
      if (policy && step === 12) {
        assert.match(result.content, /browsing was not approved \(rejected\)/u)
        assert.equal(explicitVisits.length, 0)
        return approvals.observed()
      }
      if (policy && step === 14) {
        assert.doesNotMatch(result.content, /^Error:|Action failed/u)
        return approvals.observed()
      }
      if (policy && step === 13) assert.deepEqual(parsePopupTabs(result.content).map(tab => [tab.id, tab.active]), [[source, true]])
      if (policy && step === 15) {
        const tabs = parsePopupTabs(result.content)
        assert.equal(tabs.length, 2)
        assert.equal(tabs.find(tab => tab.id === source)?.active, false)
        const child = tabs.find(tab => tab.id !== source)
        assert.equal(child.active, true)
        assert.ok(child.url === 'about:blank' || child.url === this.foreignBase() + 'popup-explicit')
        explicitChild = child.id
      }
      if (policy && step === 16) {
        assert.match(result.content, /^Wait completed\n/u)
        assert.ok(result.content.includes(`- [${explicitChild}] (active) Explicit foreign page — ${this.foreignBase()}popup-explicit (complete)\n`))
        assert.ok(result.content.includes(`\nSnapshot tab: [${explicitChild}]\n`))
      }
      if (policy && step === 19) assert.deepEqual(parsePopupTabs(result.content).map(tab => [tab.id, tab.active]), [[source, true]])
    },
    verify() {
      if (foreignFailure) throw foreignFailure
      assert.deepEqual(visits, ['/popup-child-click', '/popup-child-key', '/popup-user-child'])
      assert.equal(childInputs.length, 1)
      assert.deepEqual([...sourceInputs].sort(), ['click', 'foreign', 'key', 'user'])
      assert.equal(rendered.size, 2)
      assert.equal(foreignRequests, 0)
      assert.equal(selected && manual && personalChecked, true)
      assert.ok(cors.shellOrigin)
      assert.ok(cors.requests.some(request => request.method === 'GET' && request.path === '/popup/stage' && request.allowed))
      assert.ok(cors.requests.some(request => request.method === 'OPTIONS' && request.requestedMethod === 'POST'
        && request.requestedHeaders.join() === 'content-type' && request.origin === cors.shellOrigin && request.allowed))
      assert.ok(cors.requests.every(request => request.allowed && request.origin === cors.shellOrigin))
      if (policy) {
        assert.deepEqual(explicitVisits, ['/popup-explicit'])
        assert.deepEqual(approvals.decisions.map(value => value.outcome), ['rejected', 'allowed-once'])
        assert.notEqual(approvals.decisions[0].approvalId, approvals.decisions[1].approvalId)
        assert.deepEqual(foreignObservedRequests, [{ method: 'GET', path: '/popup-explicit', explicitApprovalAccepted: true,
          approvalId: approvals.decisions[1].approvalId, callId: approvals.decisions[1].callId, url: approvals.decisions[1].url }])
      }
      return { agentBackgroundPopups: 2, manualPausedPopups: 1, explicitChildInputs: 1,
        sourceAssignmentPreserved: true, personalSelectionPreserved: true, isolatedProfilePreserved: true,
        personalProfileUnchanged: true, refusedPopupRequests: 0, renderedBackgroundTabs: rendered.size,
        trustedSourceInputs: sourceInputs.length, fixtureShellOrigin: cors.shellOrigin, observedShellCorsRequests: cors.requests,
        ...(policy ? { explicitCrossOriginRequests: explicitVisits.length, explicitNavigationApprovals: approvals.decisions,
          explicitRejectKeptSource: true, explicitApprovedProfilePreserved: true, sourceAssignmentRestored: true, foreignObservedRequests } : {}) }
    },
    diagnostics() { return { source, clickMessage: clickMessage?.split('\n')[0], lastTabs,
      trustedSourceInputs: [...sourceInputs], visits: [...visits], foreignRequests, foreignObservedRequests, explicitVisits, approvals: approvals?.decisions,
      approvalTransport: approvals?.diagnostics(), selected, cors } },
  }
}
