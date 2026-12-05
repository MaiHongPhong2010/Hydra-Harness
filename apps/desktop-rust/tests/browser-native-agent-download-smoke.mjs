// Exercise Windows Agent download approvals through the built Host and a loopback model.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { zstdDecompressSync } from 'node:zlib'

assert.equal(process.platform, 'win32')
const hidden = process.argv.includes('--hidden')
const home = mkdtempSync(join(tmpdir(), 'Hydra Agent Downloads '))
const directory = join(home, 'downloads')
mkdirSync(directory)
const sentinel = Buffer.from('Existing user file must survive.\n')
const contents = readFileSync(new URL('./fixtures/browser-agent-download.txt', import.meta.url))
const html = readFileSync(new URL('./fixtures/browser-agent-download.html', import.meta.url))
writeFileSync(join(directory, 'agent-report.txt'), sentinel)
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js')
const scenarios = [
  { name: 'ask', policy: 'ask', success: true },
  { name: 'allow', policy: 'allow', success: true },
  { name: 'background', policy: 'ask', success: true },
  { name: 'deny', policy: 'ask', success: false },
  { name: 'block', policy: 'block', success: false },
  { name: 'replace-document', policy: 'ask', success: false },
  { name: 'takeover-approval', policy: 'ask', success: false },
  { name: 'revoke-approval', policy: 'ask', success: false },
  { name: 'cancel-approval', policy: 'ask', success: false, cancelled: true },
  { name: 'takeover-transfer', policy: 'ask', success: false, slow: true },
  { name: 'revoke-transfer', policy: 'ask', success: false, slow: true },
  { name: 'block-transfer', policy: 'allow', success: false, slow: true },
  { name: 'cancel-transfer', policy: 'allow', success: false, slow: true, cancelled: true },
]
const runs = new Map()
const observedResults = new Map()
const denied = 'BROWSER_POLICY_DENIED: Download was not approved. No file was published.'
const cancelled = 'Download was cancelled before publication. No file was published.'
const consoleMarker = 'HYDRA_CANCELLED_ATTACHMENT_CONSOLE_MARKER'
const consoleChecks = 4

function observationChecks(run, origin) {
  const tab = { tab_id: run.tabId }
  const url = origin + '/agent-download-page?case=' + run.scenario.name
  const other = origin + '/personal?observation=other-tab'
  const replaced = origin + '/personal?observation=replaced-document'
  switch (run.scenario.name) {
    case 'deny':
      return [
        { tool: 'browser_console_messages', args: { ...tab, level: 'error' }, notice: denied, url, console: 'present', context: 'after refused attachment' },
        { tool: 'browser_state', args: tab, notice: denied, url },
        { tool: 'browser_wait', args: { ...tab, seconds: 1 }, notice: denied, url, view: 'Snapshot revision:' },
        { tool: 'browser_find', args: { ...tab, text: 'Public synthetic Agent download fixture.' }, notice: denied, url, view: 'Metadata captured at:' },
        { tool: 'browser_open_tab', args: { url: other }, url: other, newTab: true },
        { tool: 'browser_state', args: tab, notice: denied, url, view: '(background)' },
        { tool: 'browser_console_messages', args: { tab_id: run.otherTab, level: 'error' }, url: other, console: 'absent', context: 'another tab' },
        { tool: 'browser_state', args: { tab_id: run.otherTab }, url: other },
        { tool: 'browser_close_tab', args: { tab_id: run.otherTab }, notice: denied, url },
        { tool: 'browser_navigate', args: { ...tab, url: replaced }, url: replaced },
        { tool: 'browser_console_messages', args: { ...tab, level: 'error' }, url: replaced, console: 'absent', context: 'after real navigation' },
      ]
    case 'block':
      return [
        { tool: 'browser_wait_for', args: { ...tab, text: denied, time: 6 }, notice: denied, url, view: 'Wait completed' },
        { tool: 'browser_close', args: {} },
        { tool: 'browser_open_tab', args: { url }, url, newTab: true },
        { tool: 'browser_state', args: { tab_id: run.otherTab }, url },
        { tool: 'browser_close', args: {} },
      ]
    case 'block-transfer':
      return [
        { tool: 'browser_wait_for', args: { ...tab, text: cancelled, time: 6 }, notice: cancelled, url, view: 'Wait completed' },
      ]
    default:
      return []
  }
}

function assertObservation(run, result, check) {
  const text = result?.content
  assert.equal(typeof text, 'string')
  const label = run.scenario.name + ' ' + check.tool + (check.context ? ' ' + check.context : '')
  const outcomes = text.split('\n').filter(line => line === denied || line === cancelled)
  assert.deepEqual(outcomes, check.notice ? [check.notice] : [], label + ' returned a wrong download outcome')
  for (const privateValue of [directory, 'agent-report.txt', '/agent-download-file', sentinel.toString().trim()]) {
    assert.ok(!text.includes(privateValue), label + ' disclosed download details')
  }
  assert.doesNotMatch(text, /^Action failed:|^Page readiness timed out;/m, label)
  if (check.console) {
    const metadata = text.indexOf('\nTab [')
    assert.notEqual(metadata, -1, label + ' omitted console metadata')
    assert.equal(text.slice(0, metadata), check.console === 'present' ? '[error] ' + consoleMarker : 'No retained console messages.', label)
    assert.doesNotMatch(text, /Snapshot captured at:|Snapshot tab:|Interactive elements/u, label + ' read a page snapshot instead of console evidence')
    assert.ok(text.includes('\nMetadata captured at: '), label + ' omitted capture time')
  }
  if (check.view) assert.ok(text.includes(check.view), label + ' returned a wrong view')
  if (check.tool === 'browser_close') {
    assert.equal(text, 'Browser closed.')
  } else {
    if (check.url) assert.ok(text.includes(check.url), label + ' returned a wrong document URL')
    const tab = /^(?:Snapshot tab: |Tab )\[(\d+)\]/m.exec(text)
    assert.ok(tab, label + ' omitted its snapshot tab')
    const tabId = Number(tab[1])
    if (check.newTab) {
      assert.notEqual(tabId, run.tabId, label + ' reused the original tab')
      run.otherTab = tabId
    }
    if (check.tool === 'browser_close_tab') {
      assert.equal(tabId, run.tabId, label + ' did not return to the original tab')
    } else if (check.args.tab_id !== undefined) {
      assert.equal(tabId, check.args.tab_id, label + ' read a wrong tab')
    }
  }
  assert.equal(result.tool_call_id, run.observationId)
  observedResults.set(result.tool_call_id, text)
}
let current
let failure
let verified = false
const diagnostics = () => current ? ({ scenario: current.scenario.name, step: current.step, requested: current.requested === true,
  modelHeld: current.modelHeld === true, modelClosed: current.modelClosed === true, closedBeforeComplete: current.closedBeforeComplete === true,
  cancelReady: current.cancelReady === true, calls: current.calls, lastTool: current.lastTool }) : { scenario: null }
function* sessionEvents() {
  const root = join(home, 'sessions')
  for (const file of readdirSync(root, { recursive: true })) {
    if (!/\.jsonl(?:\.zstd)?$/u.test(file)) continue
    const bytes = readFileSync(join(root, file))
    const text = (file.endsWith('.zstd') ? zstdDecompressSync(bytes) : bytes).toString('utf8')
    for (const line of text.split('\n')) {
      if (!line.trim()) continue
      const event = JSON.parse(line)
      yield { file, event }
    }
  }
}

const cancellationLog = () => [...sessionEvents()].flatMap(({ file, event }) =>
  ['turn/start', 'turn/end', 'approval/asked', 'approval/decided'].includes(event.type)
    ? [{ file, type: event.type, seq: event.seq, time: event.time,
        data: event.type === 'approval/asked' ? { id: event.data.id, toolName: event.data.toolName } : event.data }]
    : [])

const staged = () => readdirSync(directory).some(name => {
  if (!name.endsWith('.part')) return false
  try { return statSync(join(directory, name)).size > 0 } catch (error) {
    if (error.code === 'ENOENT') return false
    throw error
  }
})
const json = (response, value) => response.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(value))
const readBody = async request => JSON.parse(Buffer.concat(await Array.fromAsync(request)).toString())
const server = createServer(async (request, response) => {
  try {
    const origin = 'http://127.0.0.1:' + server.address().port
    const url = new URL(request.url, origin)
    if (request.headers.origin) {
      assert.match(request.headers.origin, /^http:\/\/127\.0\.0\.1:\d+$/u)
      response.setHeader('Access-Control-Allow-Origin', request.headers.origin)
      response.setHeader('Access-Control-Allow-Headers', 'content-type')
      response.setHeader('Access-Control-Allow-Methods', 'GET, POST, OPTIONS')
    }
    if (request.method === 'OPTIONS') { response.writeHead(204).end(); return }
    if (request.method === 'GET' && url.pathname === '/agent-download-page') {
      const marker = url.searchParams.get('case') === 'deny'
        ? '<button id="emit-console-marker">Emit console marker</button><script>document.getElementById("emit-console-marker").onclick=event=>{if(!event.isTrusted)throw Error("Untrusted marker input");console.error(' + JSON.stringify(consoleMarker) + ')}</script>'
        : ''
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(Buffer.concat([html, Buffer.from(marker)]))
      return
    }
    if (request.method === 'GET' && url.pathname === '/personal') {
      response.writeHead(200, { 'Content-Type': 'text/html' }).end('<title>Personal download fixture</title><p>User tab</p>')
      return
    }
    if (request.method === 'GET' && url.pathname === '/agent-download-file') {
      const run = runs.get(url.searchParams.get('case'))
      assert.ok(run, 'File request must identify its exact scenario')
      run.requested = true
      const bytes = run.scenario.slow ? Buffer.concat([contents, Buffer.alloc(64 * 1024, 65)]) : contents
      response.writeHead(200, { 'Content-Type': 'application/octet-stream',
        'Content-Disposition': 'attachment; filename="agent-report.txt"', 'Content-Length': bytes.length })
      if (run.scenario.slow) {
        response.write(bytes.subarray(0, 16 * 1024))
        await run.release.promise
        if (!response.destroyed) response.end(bytes.subarray(16 * 1024))
      } else response.end(bytes)
      return
    }
    if (request.method === 'GET' && url.pathname === '/fixture/page-command') {
      json(response, { replace: runs.get(url.searchParams.get('case'))?.replace === true })
      return
    }
    if (request.method === 'GET' && url.pathname === '/fixture/config') { json(response, { directory, scenarios }); return }
    if (request.method === 'GET' && url.pathname === '/fixture/state') { json(response, { staged: staged() }); return }
    if (request.method === 'GET' && url.pathname === '/fixture/diagnostics') { json(response, diagnostics()); return }
    if (request.method === 'POST' && url.pathname.startsWith('/fixture/')) {
      const body = await readBody(request)
      const run = runs.get(body.name)
      switch (url.pathname) {
        case '/fixture/begin': {
          assert.ok(!current || current.completed)
          const scenario = scenarios.find(item => item.name === body.name)
          assert.ok(scenario)
          current = { scenario, step: 0, baseActions: scenario.name === 'deny' ? 5 : 3, calls: [], release: Promise.withResolvers(), done: Promise.withResolvers() }
          runs.set(body.name, current)
          break
        }
        case '/fixture/replace': assert.ok(run); run.replace = true; break
        case '/fixture/release': assert.ok(run); run.release.resolve(); break
        case '/fixture/cancel-ready':
          assert.ok(run?.scenario.cancelled)
          assert.equal(run.step, 4)
          assert.equal(run.modelHeld, true)
          assert.notEqual(run.modelClosed, true)
          run.cancelReady = true
          break
        case '/fixture/complete': {
          assert.ok(run)
          for (let attempt = 0; attempt < 160 && (run.step < run.baseActions + 1 || !run.requested || staged()
            || (run.scenario.cancelled && !run.modelClosed)); attempt++) await delay(50)
          assert.equal(run.requested, true)
          assert.equal(run.step, run.baseActions + 1)
          assert.equal(staged(), false)
          if (run.scenario.cancelled) {
            assert.equal(run.cancelReady, true)
            assert.equal(run.closedBeforeComplete, true, 'Cancellation must close the held model response before fixture completion')
          }
          // Block emits no native question or receipt. Wait beyond its queued event before checking disk.
          if (run.scenario.policy === 'block') await delay(250)
          const completed = scenarios.filter(item => runs.has(item.name) && (runs.get(item.name).completed || item.name === body.name) && item.success).length
          assert.equal(readdirSync(directory).filter(name => !name.endsWith('.part')).length, completed + 1)
          assert.deepEqual(readFileSync(join(directory, 'agent-report.txt')), sentinel)
          for (let index = 1; index <= completed; index++) assert.deepEqual(readFileSync(join(directory, 'agent-report (' + index + ').txt')), contents)
          assert.ok(!readdirSync(directory).some(name => name.endsWith('.part')))
          run.completed = true
          run.done.resolve()
          break
        }
        case '/fixture/verify':
          assert.equal(runs.size, scenarios.length)
          assert.ok([...runs.values()].every(run => run.completed))
          verified = true
          break
        default: assert.fail('Unexpected fixture command ' + url.pathname)
      }
      json(response, {})
      return
    }
    if (request.method !== 'POST' || !url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
    const body = await readBody(request)
    const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
    let action
    const run = current
    if (toolTurn) {
      assert.ok(run)
      const result = body.messages.findLast(message => message.role === 'tool')
      run.lastTool = JSON.stringify(result ?? null).slice(0, 6000)
      const step = run.step++
      if (step === 1) {
        const tab = /^Snapshot tab: \[(\d+)\]/m.exec(result?.content ?? '')
        assert.ok(tab, 'Opening the agent page must identify its tab')
        run.tabId = Number(tab[1])
      }
      if (run.observation) assertObservation(run, result, run.observation)
      const actions = [
        ['browser_open_tab', { url: origin + '/agent-download-page?case=' + run.scenario.name }],
        ['browser_snapshot', {}],
        ...run.scenario.name === 'deny' ? [
          ['browser_click', { target: '#emit-console-marker', tab_id: run.tabId }],
          ['browser_console_messages', { tab_id: run.tabId, level: 'error' }, {
            tool: 'browser_console_messages', args: { tab_id: run.tabId, level: 'error' }, console: 'present',
            url: origin + '/agent-download-page?case=deny', context: 'before attachment',
          }],
        ] : [],
        ['browser_click', { target: '#download' }],
      ]
      assert.equal(actions.length, run.baseActions)
      const checks = observationChecks(run, origin)
      assert.ok(step <= actions.length + checks.length, 'Unexpected model request after the fixture turn')
      if (step > 0) assert.doesNotMatch(run.lastTool, /embedded browser exited|failed to start|operation is unavailable/i)
      if (step === actions.length) {
        run.modelHeld = true
        response.once('close', () => {
          run.modelClosed = true
          run.closedBeforeComplete = !run.completed
        })
        await run.done.promise
        if (response.destroyed) return
      }
      run.observation = step >= actions.length ? checks[step - actions.length] : actions[step]?.[2]
      run.observationId = run.observation ? 'download-' + run.scenario.name + '-' + run.step : undefined
      action = run.observation ? [run.observation.tool, run.observation.args] : actions[step]
      if (action) {
        assert.ok(body.tools.some(tool => tool.function?.name === action[0]), 'Missing fixture tool ' + action[0])
        run.calls.push(action[0])
      }
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
      id: 'agent-download', model: body.model, object: 'chat.completion.chunk', created: 0,
      choices: [{ index: 0, delta, finish_reason }],
    }) + '\n\n')
    if (action) {
      send({ role: 'assistant', tool_calls: [{ index: 0, id: 'download-' + run.scenario.name + '-' + run.step,
        type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      send({ role: 'assistant', content: toolTurn ? 'Download fixture finished ' + run.scenario.name : 'Download fixture' }, null)
      send({}, 'stop')
    }
    response.end('data: [DONE]\n\n')
  } catch (error) {
    failure ??= error
    if (!response.headersSent) response.writeHead(500)
    response.end(String(error))
  }
})

try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const origin = 'http://127.0.0.1:' + server.address().port
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => {
    const key = name.toUpperCase()
    return !key.startsWith('HYDRA_') && !/KEY|TOKEN|SECRET|PASSWORD/u.test(key)
      && (!hidden || !key.startsWith('WEBVIEW2_'))
  }))
  const { stdout, stderr } = await promisify(execFile)(process.execPath, [cli, 'desktop', hidden ? '--smoke-browser-hidden' : '--smoke-browser'], {
    cwd: home, windowsHide: true,
    env: { ...environment,
      ...(process.env.HYDRA_DESKTOP_RUST_BIN ? { HYDRA_DESKTOP_RUST_BIN: process.env.HYDRA_DESKTOP_RUST_BIN } : {}),
      HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'), HYDRA_TELEMETRY_DISABLED: '1',
      ...(hidden ? { TEMP: home, TMP: home, TMPDIR: home } : {}),
      DEEPSEEK_API_KEY: 'agent-download-fixture', DEEPSEEK_BASE_URL: origin,
      HYDRA_DESKTOP_BROWSER_FIXTURE: origin + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-downloads',
    }, timeout: 300_000,
  })
  process.stdout.write(stdout)
  process.stderr.write(stderr)
  if (failure) throw failure
  assert.match(stdout, hidden ? /^hydra desktop rust: hidden WebView2 Agent download approvals passed$/m : /native Browser pane navigated isolated tabs/)
  assert.equal(verified, true)
  assert.equal([...runs.values()].reduce((total, run) => total + run.calls.length, 0), scenarios.length * 3 + 14 + consoleChecks + 1)
  assert.equal(observedResults.size, 14 + consoleChecks)
  for (const { event } of sessionEvents()) {
    if (event.type !== 'tool/result') continue
    const { source, content } = event.data.message
    const callId = source.callId
    if (!observedResults.has(callId)) continue
    assert.deepEqual(content, [{
      type: 'tool-result', toolCallId: callId, isError: false,
      content: [{ type: 'text', text: observedResults.get(callId) }],
    }], 'Logged tool evidence differs from model input')
    observedResults.delete(callId)
  }
  assert.equal(observedResults.size, 0, 'Model-visible outcomes are missing from the durable session log')
  console.log('Windows Agent downloads passed ' + scenarios.length + ' approval, tab, publication and revocation cases.')
  console.log('Windows Agent download evidence passed full, diff and metadata output, tab, document and connection isolation, and session replay.')
  console.log('Windows cancelled attachment console passed baseline, retained marker and exact denial evidence, navigation reset and cross-tab isolation.')
} catch (error) {
  console.error('Agent download fixture diagnostics: ' + JSON.stringify(diagnostics()))
  try { console.error('Agent download cancellation log: ' + JSON.stringify(cancellationLog())) }
  catch (logError) { console.error('Agent download cancellation log unavailable: ' + String(logError)) }
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  if (failure) throw failure
  throw error
} finally {
  for (const run of runs.values()) { run.release.resolve(); run.done.resolve() }
  server.close()
  server.closeAllConnections()
  assert.equal(dirname(resolve(home)), resolve(tmpdir()))
  assert.ok(home.startsWith(join(tmpdir(), 'Hydra Agent Downloads ')))
  rmSync(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
