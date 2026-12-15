// Exercise the injected pane readiness and initial native tab checks without a GUI.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../src/browser_platform_smoke.js', import.meta.url), 'utf8')
function between(start, end) {
  const from = source.indexOf(start)
  const to = source.indexOf(end, from)
  assert.ok(from >= 0 && to > from)
  return source.slice(from, to)
}
const until = between('  const until = async', '  let serial =')
const address = source.split('\n').find(line => line.includes('  const address = () =>'))
assert.ok(address)
const pane = between('    const blockingDialog =', '    if (agentCookieSmoke) {')

function fixture(state, disabled = false) {
  const calls = []
  const field = {}
  const completion = runInNewContext('(async () => {\n' + until + '\n' + address + '\n' + pane + '\n})()', {
    nativeHost: false,
    agentCookieSmoke: false,
    api: { request: async (request) => { calls.push({ kind: request.kind }); return state } },
    document: {
      querySelectorAll: (selector) => {
        assert.equal(selector, '[role="dialog"][aria-modal="true"]')
        return []
      },
      querySelector: (selector) => {
        if (selector === 'input[aria-label="Browser address"]:not(:disabled)') return disabled ? null : field
        if (selector === 'input[aria-label="Browser address"]') return field
        return null
      },
    },
    window: { dispatchEvent: (event) => { calls.push({ type: event.type, detail: event.detail }) } },
    CustomEvent: class {
      constructor(type, options) { this.type = type; this.detail = options.detail }
    },
    setTimeout: callback => queueMicrotask(callback),
  })
  return { completion, calls }
}

test('accepts an enabled pane with exactly one active blank tab before navigation', async () => {
  const f = fixture({ active: 7, tabs: [{ id: 7, url: '' }] })
  await f.completion
  assert.deepEqual(f.calls, [{ kind: 'state' }])
})

for (const [label, state] of [
  ['missing tabs', { active: null, tabs: [] }],
  ['foreign active tab', { active: 9, tabs: [{ id: 7, url: '' }] }],
  ['no active tab', { active: null, tabs: [{ id: 7, url: '' }] }],
  ['nonblank initial page', { active: 7, tabs: [{ id: 7, url: 'https://foreign.invalid/' }] }],
  ['multiple initial tabs', { active: 7, tabs: [{ id: 7, url: '' }, { id: 8, url: '' }] }],
]) {
  test('rejects ' + label + ' before navigation', async () => {
    const f = fixture(state)
    await assert.rejects(f.completion, /Expected one active blank tab before the first navigation/u)
    assert.deepEqual(f.calls, [{ kind: 'state' }])
  })
}

test('rejects a permanently disabled address field with diagnostics before inspecting tabs', async () => {
  const f = fixture({ active: 7, tabs: [{ id: 7, url: '' }] }, true)
  await assert.rejects(f.completion, /Browser pane did not become ready: .*"address":"disabled"/u)
  assert.equal(f.calls.length, 160)
  assert.ok(f.calls.every(call => call.type === 'hydra:open-desktop-panel' && call.detail === 'browser'))
})

const writer = { sessionId: 'native-cookie-owner', blank: false }
async function openCliCookie(phase, items = [], overrideId) {
  let next
  const calls = []
  const open = runInNewContext(source, {
    URL, URLSearchParams,
    window: { hydraBrowser: { basicNavigation: true } },
    location: { href: 'http://localhost/', replace: url => { next = new URL(url, 'http://localhost/') } },
    fetch: async (_, request) => {
      const { method, payload } = JSON.parse(request.body)
      calls.push([method, payload])
      const value = {
        'host.describe': { cwd: '/work' },
        'workspace.create': { workspace: { workspaceId: 'project' } },
        'session.list': { items },
        'session.create': { sessionId: overrideId ?? payload.sessionId },
        'session.selectModel': {},
      }[method]
      return { ok: true, json: () => ({ result: { ok: true, value } }) }
    },
  })
  await open('http://localhost/', 'agent-cookie-' + phase)
  return { calls, next: next.searchParams }
}

test('the CLI reopens the writer and prepares a different chat in the same workspace before reload', async () => {
  for (const [phase, expected] of [['write', writer.sessionId], ['read', writer.sessionId], ['other', 'native-cookie-other']]) {
    const { calls, next } = await openCliCookie(phase, phase === 'write' ? [] : [writer])
    assert.equal(next.get('browser-platform-smoke'), 'fixture')
    assert.equal(next.get('session'), expected)
    assert.deepEqual(calls[1], ['workspace.create', { path: '/work' }])
    assert.deepEqual(calls.at(-2), ['session.create', { sessionId: expected, workspaceId: 'project' }])
    assert.equal(calls.at(-1)[0], 'session.selectModel')
    assert.equal(calls.at(-1)[1].sessionId, expected)
  }
})

for (const [reason, phase, items, override] of [
  ['missing writer', 'read', []],
  ['blank writer', 'other', [{ ...writer, blank: true }]],
  ['reused isolation chat', 'other', [writer, { sessionId: 'native-cookie-other' }]],
  ['mismatched Host session', 'other', [writer], writer.sessionId],
]) {
  test('the CLI rejects a ' + reason + ' before selecting a model', async () => {
    const { calls, next } = await openCliCookie(phase, items, override)
    assert.equal(next.get('browser-platform-smoke'), 'error')
    assert.equal(calls.some(([method]) => method === 'session.selectModel'), false)
  })
}

const ownerProbe = between('      const sessionId = owner.searchParams.get', '      if (nativeHost && recoverySmoke) {')
const resultProbe = between('      let approvalSeen = false', '      if (nativeHost) {')
const cookiePhase = 'agent-cookie-read'
function runProbe(code, globals) {
  return runInNewContext('(async () => {\n' + until + '\n' + code + '\n})()', {
    nativeHost: false, cookiePhase, setTimeout: callback => queueMicrotask(callback), ...globals,
  })
}
function composer(session = 'owner', phase = 'plain', visible = true) {
  return { dataset: { quoteComposer: session, phase }, disabled: true, getClientRects: () => visible ? [{}] : [] }
}
function ownerFixture(fields, advance = () => {}) {
  const binds = []
  let ticks = 0
  const completion = runProbe(ownerProbe, {
    owner: { searchParams: new URLSearchParams('session=owner') },
    blockingDialog: () => null,
    document: { querySelectorAll: selector => {
      assert.equal(selector, 'textarea[data-quote-composer]')
      return fields()
    } },
    api: { bindSession: async session => { binds.push({ session, tick: ticks }) } },
    setTimeout: callback => { advance(++ticks); queueMicrotask(callback) },
  })
  return { completion, binds }
}

test('binds only after the matching visible owner becomes plain, even with its editor disabled', async () => {
  let fields = [composer('other'), composer('owner', 'plain', false)]
  const f = ownerFixture(() => fields, tick => { fields = [composer('owner', tick === 1 ? 'loading' : 'plain')] })
  await f.completion
  assert.deepEqual(f.binds, [{ session: 'owner', tick: 2 }])
})

for (const [label, fields] of [
  ['hidden owner', [composer('owner', 'plain', false)]],
  ['wrong owner', [composer('other')]],
  ['absent owner', []],
  ['owner still loading', [composer('owner', 'loading')]],
]) {
  test('does not bind with ' + label, async () => {
    const f = ownerFixture(() => fields)
    await assert.rejects(f.completion, /Agent cookie owner agent-cookie-read did not become ready: (missing|loading)/u)
    assert.deepEqual(f.binds, [])
  })
}

function resultFixture(tabs, buttons = []) {
  return runProbe(resultProbe, {
    document: { querySelectorAll: selector => {
      assert.equal(selector, '[data-approval-key] button')
      return buttons
    } },
    snapshot: async () => ({ tabs }), ownerEditor: () => composer(),
  })
}

test('clicks only an enabled Allow once approval before accepting the current agent phase', async () => {
  const clicked = []
  const buttons = [
    ['Allow once', true], ['Allow always', false], ['Block', false], [' Allow once ', false],
  ].map(([textContent, disabled], index) => ({ textContent, disabled, click: () => clicked.push(index) }))
  await resultFixture([{ agent: true, title: cookiePhase }], buttons)
  assert.deepEqual(clicked, [3])
})

for (const [label, tabs, count] of [
  ['non-agent matching title', [{ agent: false, title: cookiePhase }], 0],
  ['stale agent phase', [{ agent: true, title: 'agent-cookie-write' }], 1],
]) {
  test('rejects ' + label + ' and never clicks a disabled approval', async () => {
    let clicked = 0
    const buttons = [{ textContent: 'Allow once', disabled: true, click: () => { clicked++ } }]
    await assert.rejects(resultFixture(tabs, buttons), new RegExp('Agent cookie fixture result agent-cookie-read did not become ready: .*"approvalSeen":false,"agentTabs":' + count))
    assert.equal(clicked, 0)
  })
}
