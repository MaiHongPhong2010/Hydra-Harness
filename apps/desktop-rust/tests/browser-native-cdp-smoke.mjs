// Exercise approved CDP metrics and document lifecycle events through the packaged Host and hidden WebView2.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { existsSync } from 'node:fs'
import { mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { promisify } from 'node:util'

assert.equal(process.platform, 'win32')
for (const key of ['HYDRA_TEST_CLI_ENTRY', 'HYDRA_DESKTOP_RUST_BIN']) {
  assert.ok(process.env[key] && isAbsolute(process.env[key]) && existsSync(process.env[key]), key)
}
const turns = new Map()
const modelEvidence = []
const layout = 'Page.getLayoutMetrics'
const performance = 'Performance.getMetrics'
const diagnostics = 'browser_cdp_command'
const read = method => [diagnostics, { method }]
const lifecycle = 'Page.lifecycleEvent'
const events = 'browser_cdp_read_events'
const readEvents = args => [events, args ?? {}]
const span = { '/cdp/page-1': 2468, '/cdp/page-2': 3456, '/cdp/page-3': 5678, '/personal': 10010 }
let base
let revision = 1
let initialEvents

const lifecyclePage = output => {
  const lines = output.split('\n')
  const cursor = /Cursor: (\d+)$/u.exec(lines.pop())
  assert.ok(cursor, output)
  const milestones = []
  while (lines.length > 0) {
    const event = /^\[(\d+)\] Page\.lifecycleEvent$/u.exec(lines.shift())
    assert.ok(event, output)
    const params = JSON.parse(lines.shift())
    assert.deepEqual(Object.keys(params).sort(), ['name', 'timestamp'])
    assert.ok(Number.isFinite(params.timestamp) && params.timestamp > 0)
    milestones.push({ sequence: Number(event[1]), ...params })
  }
  return { milestones, cursor: Number(cursor[1]) }
}
let verified = false
let failure
const json = (response, data) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(data))
const server = createServer(async (request, response) => {
  response.setHeader('Access-Control-Allow-Origin', '*')
  try {
    const url = new URL(request.url, base)
    if (request.method === 'GET' && Object.hasOwn(span, url.pathname)) {
      const page = Number(url.pathname.at(-1))
      const poll = page < 3 ? '<script>const timer=setInterval(async()=>{const next=await (await fetch("/cdp/advance",{cache:"no-store"})).json();if(next>'
        + page + '){clearInterval(timer);location.assign("/cdp/page-"+next)}},100)</script>' : ''
      response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
        '<!doctype html><title>CDP metrics fixture</title><style>body{margin:0}main{width:' + span[url.pathname]
        + 'px;height:2345px;position:relative}iframe{position:absolute;top:0;left:0;width:1px;height:1px;border:0}</style>'
        + '<main>CDP metrics fixture<iframe title="Child document" src="/cdp/frame"></iframe></main>' + poll,
      )
      return
    }
    if (url.pathname === '/cdp/frame' && request.method === 'GET') {
      response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end('<!doctype html><p>Child document</p>')
      return
    }
    if (url.pathname === '/cdp/advance' && request.method === 'GET') {
      json(response, revision)
      return
    }
    if (request.method !== 'POST') { response.writeHead(404).end(); return }
    let raw = ''
    for await (const chunk of request) raw += chunk.toString()
    const body = JSON.parse(raw)
    if (url.pathname === '/cdp/advance') {
      assert.equal(body.revision, revision + 1)
      assert.ok(body.revision <= 3)
      revision = body.revision
      json(response, revision)
      return
    }
    if (url.pathname === '/cdp/verified') {
      assert.ok(Number.isSafeInteger(body.agent) && Number.isSafeInteger(body.personal) && body.agent !== body.personal)
      assert.equal(revision, 3)
      assert.deepEqual(body.loggedLifecycle.sort(), modelEvidence.slice().sort())
      verified = true
      json(response, {})
      return
    }
    if (!url.pathname.endsWith('/chat/completions')) { response.writeHead(404).end(); return }
    const modelTools = body.tools?.map(tool => tool.function) ?? []
    const toolTurn = modelTools.some(tool => tool.name === 'browser_navigate')
    const plans = {
      setup: [['browser_navigate', { url: base + '/cdp/page-1' }], ['browser_wait_for', { text: 'CDP metrics fixture', time: 5 }]],
      layout: [read(layout)], performance: [read(performance)], reject: [read(layout)],
      takeover: [read(layout)], changed: [read(layout)], refresh: [read(layout)], disabled: [],
      events: [readEvents()], eventpage: [readEvents({
        method: lifecycle, limit: 1, after_sequence: initialEvents?.milestones[0].sequence,
      })], eventempty: [readEvents({ after_sequence: initialEvents?.cursor })],
      eventreject: [readEvents()], eventtakeover: [readEvents()], eventchanged: [readEvents()],
      eventcurrent: [readEvents({ after_sequence: initialEvents?.cursor })],
    }
    const task = body.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content))
      .findLast(text => Object.hasOwn(plans, /CDP ([a-z]+)/u.exec(text)?.[1]))
    const phase = /CDP ([a-z]+)/u.exec(task ?? '')?.[1]
    const seq = turns.get(phase) ?? 0
    if (toolTurn) {
      assert.ok(phase && Object.hasOwn(plans, phase), task)
      const command = modelTools.find(tool => tool.name === diagnostics)
      assert.equal(command !== undefined, phase !== 'setup' && phase !== 'disabled', 'CDP tool registration in ' + phase)
      const reader = modelTools.find(tool => tool.name === events)
      assert.equal(reader !== undefined, command !== undefined, 'CDP event registration in ' + phase)
      if (command) {
        assert.deepEqual(command.parameters.properties.method.enum, [layout, performance])
        assert.equal('params' in command.parameters.properties, false)
        assert.deepEqual(reader.parameters.properties.method.enum, [lifecycle])
      }
      if (seq > 0) {
        const output = body.messages.findLast(message => message.role === 'tool')?.content
        assert.equal(typeof output, 'string')
        const [header, ...lines] = output.split('\n')
        if (['events', 'eventpage', 'eventcurrent'].includes(phase)) modelEvidence.push(output)
        if (phase === 'setup') assert.match(header, /^(Navigated|Wait completed)/u)
        else if (phase === 'reject' || phase === 'eventreject') assert.match(header, /not approved|rejected/u)
        else if (phase === 'takeover' || phase === 'eventtakeover') assert.match(header, /The user took over this Browser/u)
        else if (phase === 'changed' || phase === 'eventchanged') {
          assert.match(header, /The approved CDP origin, document or control revision changed/u)
        }
        else if (phase === 'events' || phase === 'eventcurrent') {
          const page = lifecyclePage(output)
          assert.deepEqual(page.milestones.map(item => item.name), ['DOMContentLoaded', 'load'])
          assert.equal(page.cursor, page.milestones[1].sequence)
          assert.equal(page.milestones[0].sequence + 1, page.cursor)
          assert.ok(page.milestones[0].timestamp <= page.milestones[1].timestamp)
          if (phase === 'events') initialEvents = page
          else assert.ok(page.milestones[0].sequence > initialEvents.cursor)
        }
        else if (phase === 'eventpage') {
          assert.deepEqual(lifecyclePage(output), { milestones: [initialEvents.milestones[1]], cursor: initialEvents.cursor })
        }
        else if (phase === 'eventempty') {
          assert.equal(output, 'No matching CDP events. Cursor: ' + initialEvents.cursor)
        }
        else if (phase === 'performance') {
          assert.equal(header, performance)
          const { metrics } = JSON.parse(lines.join('\n'))
          assert.ok(metrics.length > 0 && metrics.every(item => typeof item.name === 'string' && Number.isFinite(item.value)))
        } else {
          assert.equal(header, layout)
          const { cssContentSize } = JSON.parse(lines.join('\n'))
          assert.equal(cssContentSize.width, span[phase === 'refresh' ? '/cdp/page-2' : '/cdp/page-1'])
          assert.equal(cssContentSize.height, 2345)
        }
      }
      turns.set(phase, seq + 1)
    }
    const action = toolTurn ? plans[phase][seq] : undefined
    response.writeHead(200, { 'content-type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({ id: 'cdp-fixture', model: body.model,
      object: 'chat.completion.chunk', created: 0, choices: [{ index: 0, delta, finish_reason }] }) + '\n\n')
    if (action) {
      send({ role: 'assistant', tool_calls: [{ index: 0, id: 'cdp-' + phase + '-' + seq,
        type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      send({ role: 'assistant', content: toolTurn ? 'CDP ' + phase + ' complete' : 'CDP fixture' }, null)
      send({}, 'stop')
    }
    response.end('data: [DONE]\n\n')
  } catch (error) {
    if (!failure) console.error('CDP fixture failed', error)
    failure ??= error
    response.writeHead(500).end(String(error))
  }
})
const home = await mkdtemp(join(tmpdir(), 'Hydra CDP '))
try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  base = 'http://127.0.0.1:' + server.address().port
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(HYDRA_|WEBVIEW2_|NODE_OPTIONS$)/iu.test(name) && !/(KEY|TOKEN|PASSWORD|SECRET)/iu.test(name)))
  const result = await promisify(execFile)(process.execPath, [process.env.HYDRA_TEST_CLI_ENTRY, 'desktop', '--smoke-browser-hidden'], {
    cwd: home, timeout: 180_000, windowsHide: true, env: { ...environment,
      HYDRA_DESKTOP_RUST_BIN: process.env.HYDRA_DESKTOP_RUST_BIN, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
      TEMP: home, TMP: home, TMPDIR: home, HYDRA_TELEMETRY_DISABLED: '1', HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/',
      HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-cdp', DEEPSEEK_API_KEY: 'hydra-local-fixture', DEEPSEEK_BASE_URL: base,
    },
  })
  process.stdout.write(result.stdout)
  process.stderr.write(result.stderr)
  if (failure) throw failure
  assert.equal(verified, true)
  assert.deepEqual(Object.fromEntries(turns), { setup: 3, layout: 2, performance: 2, reject: 2,
    events: 2, eventpage: 2, eventempty: 2, eventreject: 2, eventtakeover: 2, takeover: 2,
    changed: 2, refresh: 2, eventchanged: 2, eventcurrent: 2, disabled: 1 })
  console.log('Native CDP diagnostics verified metrics, lifecycle events, cursor pages, session log, approval, takeover, stale document and personal tab')
} catch (error) {
  if (error.stdout) process.stdout.write(error.stdout)
  if (error.stderr) process.stderr.write(error.stderr)
  throw failure ?? error
} finally {
  server.closeAllConnections()
  await new Promise(resolveClose => server.close(resolveClose))
  assert.equal(dirname(resolve(home)), resolve(tmpdir()))
  await rm(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 })
}
