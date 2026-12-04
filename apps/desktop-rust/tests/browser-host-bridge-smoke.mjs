// Real Host + Browser service + authenticated stdio, with a synthetic Desktop endpoint.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { access, mkdtemp, readFile, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import { BrowserHostDispatcher } from './fixtures/browser-host-dispatcher.mjs'

const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = resolve(process.env.HYDRA_TEST_CLI_ENTRY ?? join(cwd, 'apps/cli/lib/bin.js'))
await access(cli)
const home = await mkdtemp(join(tmpdir(), 'hydra-browser-host-bridge-'))
const token = randomBytes(32).toString('hex')
const prefix = 'HYDRA_DESKTOP_BRIDGE:'
const owners = new Map()
const modelSteps = new Map([['ALPHA', 0], ['BETA', 0]])
const finished = new Set()
let child
let output = ''
let failure
const plans = {
  ALPHA: origin => [
    ['browser_navigate', { url: origin + '/alpha' }],
    ['browser_open_tab', { url: origin + '/alpha-second' }],
    ['browser_type', { tab_id: 11, target: '#value', text: 'ALPHA-only' }],
    ['browser_snapshot', { tab_id: 11 }],
    ['browser_snapshot', { tab_id: 21 }],
    ['browser_snapshot', { tab_id: 11 }],
    ['browser_snapshot', { tab_id: 11 }],
    ['browser_click', { tab_id: 11, target: '#pending' }],
    ['browser_snapshot', { tab_id: 11 }],
  ],
  BETA: origin => [
    ['browser_navigate', { url: origin + '/beta' }],
    ['browser_type', { tab_id: 21, target: '#value', text: 'BETA-only' }],
    ['browser_snapshot', { tab_id: 21 }],
    ['browser_click', { tab_id: 21, target: '#pending' }],
  ],
}
const server = createServer(async (request, response) => {
  try {
    assert.equal(request.method, 'POST')
    assert.ok(request.url.endsWith('/chat/completions'))
    const chunks = []
    let bytes = 0
    for await (const chunk of request) { bytes += chunk.length; assert.ok(bytes <= 2 * 1024 * 1024); chunks.push(chunk) }
    const body = JSON.parse(Buffer.concat(chunks).toString())
    const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
    const label = ['ALPHA', 'BETA'].find(value => JSON.stringify(body.messages).includes(`Browser bridge task ${value}`))
    let action
    if (toolTurn) {
      assert.ok(label)
      const step = modelSteps.get(label)
      const result = JSON.stringify(body.messages.findLast(message => message.role === 'tool'))
      assert.ok(!result?.includes('POISON'), 'Unauthenticated, misrouted and stale replies must not reach the model')
      assert.ok(!result?.includes(label === 'ALPHA' ? 'BETA-only' : 'ALPHA-only'), 'Independent Browser task data leaked')
      if (label === 'ALPHA') {
        if (step === 4) { assert.match(result, /Snapshot tab: \[11\] \(background\)/); assert.match(result, /ALPHA-only/) }
        if (step === 5) assert.match(result, /Agent Browser tab has closed/)
        if (step === 6) assert.match(result, /Switch back to the owning conversation/)
        if (step === 7 || step === 9) assert.match(result, /ALPHA-only/)
      } else if (step === 4) { assert.match(result, /Released BETA pending action/); assert.match(result, /BETA-only/) }
      action = plans[label](`http://127.0.0.1:${server.address().port}`)[step]
      if (action) assert.ok(body.tools.some(tool => tool.function?.name === action[0]))
      modelSteps.set(label, step + 1)
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
      id: 'browser-bridge-fixture', model: body.model, object: 'chat.completion.chunk', created: 0,
      choices: [{ index: 0, delta, finish_reason }],
    }) + '\n\n')
    if (action) {
      send({ role: 'assistant', tool_calls: [{ index: 0, id: `${label}-${modelSteps.get(label)}`, type: 'function',
        function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      send({ role: 'assistant', content: label ? `${label} bridge task complete` : 'Browser bridge fixture' }, null)
      send({}, 'stop')
      if (toolTurn) finished.add(label)
    }
    response.end('data: [DONE]\n\n')
  } catch (error) { failure ??= error; response.writeHead(500).end(String(error)) }
})

const send = (message, authentication = token) => {
  const line = JSON.stringify({ token: authentication, message })
  assert.ok(Buffer.byteLength(line) <= 8 * 1024 * 1024)
  child.stdin.write(line + '\n')
}
const desktop = new BrowserHostDispatcher(owners, send)
const until = async (read, label) => {
  for (let attempt = 0; attempt < 300; attempt++) {
    if (failure) throw failure
    const value = await read()
    if (value) return value
    if (child?.exitCode !== null && child?.exitCode !== undefined) break
    await delay(50)
  }
  throw new Error(`${label}\n${JSON.stringify({ modelSteps: Object.fromEntries(modelSteps), connections: desktop.connections.size,
    recentOperations: desktop.calls.slice(-12).map(call => ({ label: call.label, method: call.method })) })}\n${output}`)
}
try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const hostSource = await readFile(new URL('../src/host.rs', import.meta.url), 'utf8')
  const bootstrap = hostSource.match(/NODE_BOOTSTRAP: &str = r#"([\s\S]*?)"#;/u)?.[1]
  assert.ok(bootstrap, 'Use the production Host shutdown/bootstrap code')
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith('HYDRA_')))
  child = spawn(process.execPath, ['--input-type=module', '--eval', bootstrap, '--', cli, 'web', '--no-open', '--host', '127.0.0.1', '--port', '0'], {
    cwd: home, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'], env: { ...environment,
      HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'), HYDRA_TELEMETRY_DISABLED: '1',
      TEMP: home, TMP: home, TMPDIR: home,
      HYDRA_RUST_DESKTOP_HOST: '1', HYDRA_DESKTOP_BROWSER_BRIDGE: 'stdio', HYDRA_DESKTOP_BRIDGE_TOKEN: token,
      DEEPSEEK_API_KEY: 'headless-browser-bridge-fixture', DEEPSEEK_BASE_URL: `http://127.0.0.1:${server.address().port}`,
    },
  })
  const exited = once(child, 'close')
  const lines = createInterface({ input: child.stdout })
  lines.on('line', line => {
    try {
      if (line.startsWith(prefix)) {
        assert.ok(Buffer.byteLength(line) <= 8 * 1024 * 1024)
        const frame = JSON.parse(line.slice(prefix.length))
        assert.equal(frame.token, token)
        desktop.receive(frame.message)
      } else output = (output + line + '\n').slice(-12_000)
    } catch (error) { failure ??= error }
  })
  child.stderr.setEncoding('utf8').on('data', chunk => { output = (output + chunk).slice(-12_000) })
  const origin = await until(() => /hydra web: (http:\/\/127\.0\.0\.1:\d+)/u.exec(output)?.[1], 'Host readiness')
  const rpc = async (method, payload) => {
    const response = await fetch(origin + '/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: method, method, payload }), signal: AbortSignal.timeout(10_000) })
    const { result } = await response.json()
    assert.equal(result.ok, true, JSON.stringify(result))
    return result.value
  }
  const sessions = {}
  await rpc('settings.update', { ns: 'browser-electron', patch: {
    controlEnabled: true, browserPermissions: { browsing: 'allow', downloads: 'block', uploads: 'block' }, navigationPolicy: 'allow',
  } })
  for (const label of ['ALPHA', 'BETA']) {
    const { sessionId } = await rpc('session.create', { projectless: true })
    sessions[label] = sessionId
    owners.set(sessionId, { label, window: label === 'ALPHA' ? 'main-fixture' : 'popout-fixture' })
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
  }
  const prompt = label => rpc('session.prompt', { sessionId: sessions[label], mode: 'queue', content: [{ type: 'text', text: `Browser bridge task ${label}` }] })
  await Promise.all([prompt('ALPHA'), prompt('BETA')])
  try {
    await until(() => desktop.pending.size === 2, 'Both independent tasks must be pending')
  } catch (error) {
    const histories = await Promise.all(Object.values(sessions).map(sessionId => rpc('session.history', { sessionId })))
    error.message += '\nSession diagnostics: ' + JSON.stringify(histories.map(history => ({ types: history.events.map(entry => entry.event.type),
      details: history.events.filter(entry => ['agent/error', 'assistant/message', 'turn/end'].includes(entry.event.type)
        || entry.event.type.includes('approval') || entry.event.type.includes('interaction')).map(entry => entry.event) }))).slice(-8_000)
    throw error
  }
  assert.equal(desktop.connections.size, 2)
  const alpha = desktop.pending.get('ALPHA')
  const beta = desktop.pending.get('BETA')
  assert.notEqual(alpha.connection.id, beta.connection.id)
  await rpc('session.cancel', { sessionId: sessions.ALPHA })
  await until(() => desktop.cancellations.some(call => call.label === 'ALPHA' && call.id === alpha.request.id), 'Matching native cancellation')
  assert.equal(desktop.pending.get('BETA'), beta)
  assert.equal(desktop.cancellations.some(call => call.label === 'BETA'), false)
  await until(async () => (await rpc('session.history', { sessionId: sessions.ALPHA })).events.some(entry => entry.event.type === 'turn/end'), 'Cancelled turn quiescence')
  desktop.release('BETA')
  await until(() => finished.has('BETA'), 'Uncancelled task completion')
  desktop.injectPoison = true
  await prompt('ALPHA')
  await until(() => finished.has('ALPHA'), 'Cancelled task resumes with its own existing tab')
  assert.equal(modelSteps.get('ALPHA'), 10)
  assert.equal(modelSteps.get('BETA'), 5)
  assert.equal(desktop.connections.size, 2, 'Resuming the session must retain its owned Browser connection')
  const history = await Promise.all(['ALPHA', 'BETA'].map(label => rpc('session.history', { sessionId: sessions[label] })))
  for (let index = 0; index < history.length; index++) {
    const log = JSON.stringify(history[index].events)
    assert.match(log, new RegExp(`${['ALPHA', 'BETA'][index]}-only`))
    assert.doesNotMatch(log, /POISON/)
    assert.doesNotMatch(log, new RegExp(`${['BETA', 'ALPHA'][index]}-only`))
  }
  assert.equal(desktop.injectPoison, false)
  child.stdin.end()
  const [code] = await Promise.race([exited, delay(10_000, undefined, { ref: false }).then(() => { throw new Error('Host did not stop after its owned stdin closed') })])
  assert.equal(code, 0, output)
  lines.close()
  console.log('Host Browser stdio passed two-session/tab isolation, policy-error propagation, exact pending cancellation, stale/authentication reply rejection and clean shutdown.')
  console.log('Desktop dispatch is synthetic; native WebView2/pop-out and attached WSL acceptance remain separate.')
} finally {
  if (child && child.exitCode === null) {
    const closed = once(child, 'close')
    child.kill('SIGKILL')
    await Promise.race([closed, delay(5_000, undefined, { ref: false }).then(() => { throw new Error('Fixture Host did not terminate') })])
  }
  server.close(); server.closeAllConnections()
  assert.equal(dirname(home), resolve(tmpdir()))
  await rm(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 })
}
