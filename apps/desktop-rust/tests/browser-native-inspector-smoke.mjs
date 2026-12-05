// Real Inspector windows are observed only on an owned, non-input Windows desktop.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto'
import { once } from 'node:events'
import { createReadStream, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { zstdDecompressSync } from 'node:zlib'

const observerSha256 = 'd043c02fd5d72bb1de8c2a36c374c6e102d0ba7dc2ba9a2dfcd8bf6a1dca9a42'
const phases = ['initial', 'agent-active', 'agent-paused', 'personal-f12', 'personal-menu', 'finished']
const sha = async path => {
  const hash = createHash('sha256')
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  return hash.digest('hex')
}
const boundedDelay = milliseconds => new Promise(resolve => setTimeout(resolve, milliseconds))

function observePrivateDesktop(python, helper, arguments_, environment, cwd) {
  const child = spawn(python, [helper, ...arguments_], {
    windowsHide: true, cwd, env: environment, stdio: ['pipe', 'pipe', 'pipe'],
  })
  const pending = new Map()
  const ready = Promise.withResolvers()
  const closed = Promise.withResolvers()
  let receipt, failure, exited = false, stderr = ''
  const reject = error => {
    failure ??= error
    ready.reject(error)
    for (const waiter of pending.values()) { clearTimeout(waiter.timer); waiter.reject(error) }
    pending.clear()
  }
  // The error may arrive before the first signed Browser assertion requests a sample.
  void ready.promise.catch(() => {})
  child.on('error', reject)
  child.stdin.on('error', error => { if (!exited && receipt === undefined) reject(error) })
  child.stderr.on('data', chunk => { stderr = (stderr + chunk.toString()).slice(-12_000) })
  const lines = createInterface({ input: child.stdout })
  lines.on('line', line => {
    try {
      assert.ok(line.length <= 1_000_000, 'Observer line exceeds the private fixture limit')
      const value = JSON.parse(line)
      if (value.event === 'ready') {
        assert.equal(value.selfTest, false)
        assert.equal(value.privateDesktopIsInput, false)
        assert.match(value.desktopName, /^HydraInspector-[a-f0-9]{32}$/u)
        assert.notEqual(value.desktopName, value.originalDesktop)
        assert.ok(Number.isSafeInteger(value.rootPid) && value.rootPid > 0)
        ready.resolve(value)
      } else if (value.event === 'windows') {
        const waiter = pending.get(value.id)
        assert.ok(waiter, 'Observer returned an unknown sample')
        assert.ok(Array.isArray(value.windows) && Number.isSafeInteger(value.ownedProcessCount) && value.ownedProcessCount > 0)
        pending.delete(value.id)
        clearTimeout(waiter.timer)
        waiter.resolve(value)
      } else if (value.event === 'complete') {
        assert.equal(receipt, undefined, 'Observer repeated its final receipt')
        receipt = { ...value }
        delete receipt.event
      } else throw new Error('Unknown private desktop observer event')
    } catch (error) { reject(error) }
  })
  child.on('close', (code, signal) => {
    exited = true
    if (pending.size > 0 || receipt === undefined) {
      reject(failure ?? new Error('Private desktop observer closed before another sample could finish'))
    }
    closed.resolve({ code, signal, receipt, failure, stderr })
  })
  return {
    ready: ready.promise,
    closed: closed.promise,
    async sample(id) {
      await ready.promise
      if (failure || exited || receipt) throw failure ?? new Error('Private desktop observer is no longer sampling')
      assert.equal(pending.has(id), false)
      return new Promise((resolve, rejectSample) => {
        const timer = setTimeout(() => {
          pending.delete(id)
          rejectSample(new Error('Private desktop Inspector observation timed out'))
        }, 5_000)
        pending.set(id, { resolve, reject: rejectSample, timer })
        child.stdin.write(JSON.stringify({ command: 'sample', id }) + '\n', error => {
          if (!error) return
          clearTimeout(timer); pending.delete(id); rejectSample(error)
        })
      })
    },
    async stop() {
      if (exited) return
      child.stdin.write(JSON.stringify({ command: 'stop' }) + '\n')
      await Promise.race([closed.promise, boundedDelay(10_000)])
      if (!exited) { child.kill(); await closed.promise }
    },
  }
}

function inspectorFixture(secret, sample) {
  const toolResults = new Map(), samples = []
  let origin, sequence = 0, stage = 0, agentTab, firstTab, secondTab, firstWindow, bothWindows
  let turns = 0, finished = false, failure
  const json = (response, value) => response.writeHead(200, { 'content-type': 'application/json' }).end(JSON.stringify(value))
  const shortcut = (proof, payload, opened) => {
    assert.ok(proof && typeof proof === 'object')
    assert.deepEqual([proof.tab, proof.agent, proof.paused, proof.opened, proof.rejected, proof.physicalInput],
      [payload.tab, payload.agent, payload.paused, opened, !opened, false])
  }
  const windows = async (phase, id) => {
    const observation = await sample(id)
    const found = observation.windows.filter(window => window.visible && window.devToolsTitle && window.class.startsWith('Chrome_WidgetWin_'))
    for (const window of found) {
      assert.ok(Number.isSafeInteger(window.hwnd) && window.hwnd > 0 && Number.isSafeInteger(window.pid) && window.pid > 0)
    }
    assert.equal(new Set(found.map(window => window.hwnd)).size, found.length)
    samples.push({ phase, id, count: found.length, windows: found, ownedProcessCount: observation.ownedProcessCount })
    return found.map(window => window.hwnd).sort((left, right) => left - right)
  }
  const server = createServer(async (request, response) => {
    try {
      assert.ok(['127.0.0.1', '::ffff:127.0.0.1'].includes(request.socket.remoteAddress))
      const base = 'http://127.0.0.1:' + server.address().port
      const url = new URL(request.url, base)
      let raw = ''
      for await (const chunk of request) {
        raw += chunk.toString()
        assert.ok(raw.length <= 8_000_000, 'Inspector fixture request is too large')
      }
      const data = raw ? JSON.parse(raw) : undefined
      if (request.method === 'GET' && ['/inspector/agent', '/inspector/personal-one', '/inspector/personal-two'].includes(url.pathname)) {
        response.writeHead(200, { 'content-type': 'text/html', 'cache-control': 'no-store' }).end(
          '<!doctype html><title>Hydra private Inspector fixture</title><style>body{margin:0;padding:16px}</style><h1>'
          + (url.pathname === '/inspector/agent' ? 'Inspector Agent ready' : 'Personal Inspector page') + '</h1><p>Synthetic local content.</p>')
        return
      }
      if (request.method === 'POST' && url.pathname === '/inspector/phase') {
        assert.ok(typeof data?.payload === 'string' && data.payload.length <= 16_384 && /^[a-f0-9]{64}$/u.test(data.signature))
        const expected = createHmac('sha256', secret).update(data.payload).digest()
        assert.equal(timingSafeEqual(expected, Buffer.from(data.signature, 'hex')), true, 'Invalid Inspector assertion signature')
        const payload = JSON.parse(data.payload)
        const host = new URL(payload.origin)
        assert.equal(host.protocol, 'http:'); assert.equal(host.hostname, '127.0.0.1')
        assert.equal(host.origin, payload.origin); assert.notEqual(host.origin, base)
        assert.equal(request.headers.origin, payload.origin)
        if (origin === undefined) origin = payload.origin
        assert.equal(payload.origin, origin)
        response.setHeader('Access-Control-Allow-Origin', origin)
        assert.equal(payload.sequence, ++sequence, 'Inspector assertion sequence changed')
        assert.equal(payload.phase, phases[stage], 'Inspector phase is out of order')
        assert.ok(Number.isSafeInteger(payload.tab) && payload.tab > 0 && payload.active === payload.tab)
        if (stage <= 2) {
          assert.equal(payload.agent, true); assert.equal(payload.paused, stage === 2)
          if (stage === 0) agentTab = payload.tab
          assert.equal(payload.tab, agentTab)
          if (stage > 0) shortcut(payload.native, payload, false)
          const before = await windows(payload.phase, 'inspector-' + sequence + '-before')
          assert.deepEqual(before, [], 'Agent Inspector path exposed a real DevTools window')
          if (stage > 0) {
            await boundedDelay(150)
            assert.deepEqual(await windows(payload.phase, 'inspector-' + sequence + '-settled'), [])
          }
          stage++
          json(response, { ready: true, count: 0 })
          return
        }
        assert.equal(payload.agent, false); assert.equal(payload.paused, false)
        assert.notEqual(payload.tab, agentTab)
        if (stage === 3) {
          shortcut(payload.native, payload, true)
          firstTab ??= payload.tab
          assert.equal(payload.tab, firstTab)
        } else if (stage === 4) {
          assert.equal(payload.method, 'context-menu')
          secondTab ??= payload.tab
          assert.equal(payload.tab, secondTab); assert.notEqual(secondTab, firstTab)
        } else {
          assert.equal(payload.tab, secondTab); assert.equal(payload.agentTab, agentTab)
          assert.deepEqual(payload.personalTabs, [firstTab, secondTab])
        }
        const current = await windows(payload.phase, 'inspector-' + sequence)
        const wanted = stage === 3 ? 1 : 2
        assert.ok(current.length <= wanted, 'Inspector opened an unexpected extra DevTools window')
        if (stage >= 4 && firstWindow !== undefined) assert.ok(current.includes(firstWindow), 'First personal Inspector window disappeared')
        const ready = current.length === wanted
        if (ready) {
          if (stage === 3) firstWindow = current[0]
          if (stage === 4) { assert.equal(new Set(current).size, 2); bothWindows = current }
          if (stage === 5) { assert.deepEqual(current, bothWindows); finished = true }
          stage++
        }
        json(response, { ready, count: current.length })
        return
      }
      if (request.method !== 'POST' || !['/chat/completions', '/v1/chat/completions'].includes(url.pathname)) {
        response.writeHead(404).end(); return
      }
      assert.equal(request.headers.authorization, 'Bearer inspector-loopback-fixture')
      const toolTurn = data.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
      const goal = data.messages.filter(message => message.role === 'user').map(message => JSON.stringify(message.content))
        .findLast(text => text.includes('INSPECTOR setup'))
      if (toolTurn) assert.ok(goal, 'Unexpected Inspector model goal')
      const actions = [
        ['browser_navigate', { url: base + '/inspector/agent' }],
        ['browser_wait_for', { text: 'Inspector Agent ready', time: 8 }],
      ]
      if (toolTurn && turns > 0) {
        const result = data.messages.findLast(message => message.role === 'tool')
        const text = typeof result?.content === 'string' ? result.content : JSON.stringify(result?.content)
        assert.ok(text && typeof result.tool_call_id === 'string')
        assert.match(text, turns === 1 ? /Navigated/u : /Wait completed/u)
        toolResults.set(result.tool_call_id, text)
      }
      const action = toolTurn ? actions[turns++] : undefined
      if (action) assert.ok(data.tools.some(tool => tool.function?.name === action[0]), action[0])
      response.writeHead(200, { 'content-type': 'text/event-stream' })
      const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
        id: 'inspector-fixture', model: data.model, object: 'chat.completion.chunk', created: 0,
        choices: [{ index: 0, delta, finish_reason }],
      }) + '\n\n')
      if (action) {
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'inspector-setup-' + (turns - 1),
          type: 'function', function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
        send({}, 'tool_calls')
      } else {
        send({ role: 'assistant', content: toolTurn ? 'Inspector setup complete' : 'Inspector fixture' }, null)
        send({}, 'stop')
      }
      response.end('data: [DONE]\n\n')
    } catch (error) {
      failure ??= error
      response.writeHead(500).end('Inspector fixture assertion failed')
    }
  })
  return {
    server, toolResults,
    check() {
      if (failure) throw failure
      assert.equal(finished, true); assert.equal(stage, phases.length); assert.equal(turns, 3)
      assert.equal(toolResults.size, 2); assert.equal(new Set(bothWindows).size, 2)
      return { assignedAgentTab: agentTab, personalTabs: [firstTab, secondTab], inspectorWindows: bothWindows,
        activeAndPausedAgentRejected: true, personalF12Observed: true, personalContextMenuObserved: true,
        initialInspectorCount: 0, finalInspectorCount: 2, samples }
    },
    diagnostic() { return { stage: phases[stage] ?? 'finished', sequence, modelTurns: turns, sampleCounts: samples.slice(-12).map(({ phase, count }) => ({ phase, count })), failure: failure?.message } },
    close() { server.closeAllConnections(); return new Promise(resolve => server.close(resolve)) },
  }
}

function replayModelEvidence(home, expected) {
  const found = new Set()
  const directory = join(home, 'sessions')
  for (const path of readdirSync(directory, { recursive: true })) {
    if (!/\.jsonl(?:\.zstd)?$/u.test(path)) continue
    const bytes = readFileSync(join(directory, path))
    for (const line of (path.endsWith('.zstd') ? zstdDecompressSync(bytes) : bytes).toString('utf8').split('\n')) {
      if (!line.trim()) continue
      const event = JSON.parse(line)
      if (event.type !== 'tool/result') continue
      const { source, content } = event.data.message
      if (!expected.has(source.callId)) continue
      assert.equal(found.has(source.callId), false)
      assert.deepEqual(content, [{ type: 'tool-result', toolCallId: source.callId, isError: false,
        content: [{ type: 'text', text: expected.get(source.callId) }] }])
      found.add(source.callId)
    }
  }
  assert.equal(found.size, expected.size, 'Inspector model-visible evidence is missing from the durable session log')
  return found.size
}

async function main() {
  assert.equal(process.platform, 'win32')
  const python = process.env.HYDRA_TEST_INSPECTOR_PYTHON
  const helper = process.env.HYDRA_TEST_INSPECTOR_OBSERVER ?? fileURLToPath(new URL('./fixtures/private_desktop.py', import.meta.url))
  const cli = process.env.HYDRA_TEST_CLI_ENTRY
  const native = process.env.HYDRA_DESKTOP_RUST_BIN
  assert.ok([python, helper, cli, native].every(path => typeof path === 'string' && isAbsolute(path) && existsSync(path)),
    'Set absolute Inspector Python, observer, paired CLI and native executable paths')
  assert.equal(await sha(helper), observerSha256, 'Inspector observer differs from the reviewed private-desktop helper')
  const scratch = process.env.HYDRA_TEST_BROWSER_INSPECTOR_ROOT ?? tmpdir()
  assert.ok(isAbsolute(scratch))
  mkdirSync(scratch, { recursive: true })
  const run = mkdtempSync(join(realpathSync(scratch), 'Hydra Inspector '))
  const home = join(run, 'home')
  mkdirSync(home)
  const resolvedHome = realpathSync(home)
  const secret = randomBytes(32).toString('hex')
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(HYDRA_|WEBVIEW2_|DEEPSEEK_|OPENAI_|ANTHROPIC_|GOOGLE_|GEMINI_)|KEY|TOKEN|PASSWORD|SECRET|CREDENTIAL|AUTH|^NODE_/iu.test(name)))
  Object.assign(environment, { TEMP: home, TMP: home, TMPDIR: home, NODE_COMPILE_CACHE: join(home, 'node-cache'),
    PYTHONDONTWRITEBYTECODE: '1', PYTHONUNBUFFERED: '1', PYTHONUTF8: '1' })
  const sources = [native, cli, helper, fileURLToPath(import.meta.url),
    fileURLToPath(new URL('../src/browser_platform_inspector_smoke.js', import.meta.url)), python, process.execPath]
  let observer, proof, hashes, observerReceipt
  const fixture = inspectorFixture(secret, id => observer.sample(id))
  try {
    hashes = await Promise.all(sources.map(sha))
    fixture.server.listen(0, '127.0.0.1')
    await once(fixture.server, 'listening')
    const base = 'http://127.0.0.1:' + fixture.server.address().port
    const envPath = join(home, 'environment.json')
    writeFileSync(envPath, JSON.stringify({ ...environment,
      HYDRA_DESKTOP_RUST_BIN: native, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
      WEBVIEW2_USER_DATA_FOLDER: join(home, 'sdk-profile'), HYDRA_TELEMETRY_DISABLED: '1',
      DEEPSEEK_API_KEY: 'inspector-loopback-fixture', DEEPSEEK_BASE_URL: base,
      HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'personal-inspector',
      HYDRA_TEST_BROWSER_INSPECTOR_SECRET: secret,
    }), { flag: 'wx', mode: 0o600 })
    const resultPath = join(run, 'observer.result.json')
    observer = observePrivateDesktop(python, helper, ['--executable', process.execPath, '--cwd', home,
      '--env-json', envPath, '--log', join(run, 'child.log'), '--result', resultPath, '--timeout', '180',
      '--', cli, 'desktop', '--smoke-browser'], environment, run)
    await observer.ready
    const completion = await observer.closed
    observerReceipt = completion.receipt
    if (completion.failure) throw completion.failure
    assert.equal(completion.code, 0, 'Private desktop observer did not exit cleanly')
    assert.equal(completion.signal, null)
    assert.ok(observerReceipt, 'Private desktop observer omitted its final receipt')
    assert.deepEqual(JSON.parse(readFileSync(resultPath, 'utf8')), observerReceipt)
    assert.equal(observerReceipt.accepted, true); assert.equal(observerReceipt.selfTest, false)
    assert.equal(observerReceipt.privateDesktopIsInput, false); assert.equal(observerReceipt.exitCode, 0)
    assert.equal(observerReceipt.desktopClosed, true); assert.equal(observerReceipt.forcedCleanup, false)
    assert.equal(observerReceipt.observerDesktopUnchanged, true); assert.equal(observerReceipt.foregroundUnchanged, true)
    assert.equal(observerReceipt.ownedProcessCountAfterExit, 0); assert.deepEqual(observerReceipt.windowsAfterExit, [])
    assert.equal(observerReceipt.ownedProcessCountAfterCleanup, 0); assert.equal(observerReceipt.privateWindowCountAfterCleanup, 0)
    const childLog = readFileSync(join(run, 'child.log'), 'utf8')
    assert.match(childLog, /Inspector fixture received the WebView2 page menu/u)
    assert.match(childLog, /Inspector fixture received the custom item selection/u)
    assert.match(childLog, /Inspector fixture opened DevTools from the WebView2 menu/u)
    assert.match(childLog, /private WebView2 personal Browser Developer tools passed/u)
    proof = fixture.check()
    proof.modelResultsReplayed = replayModelEvidence(home, fixture.toolResults)
    assert.deepEqual(await Promise.all(sources.map(sha)), hashes)
  } catch (error) {
    console.error(JSON.stringify({ event: 'native-inspector-failed', ...fixture.diagnostic(), observerReceipt: observerReceipt ?? null }))
    throw error
  } finally {
    await fixture.close()
    if (observer) await observer.stop()
    assert.equal(dirname(home), run)
    assert.equal(realpathSync(home), resolvedHome)
    await rm(home, { recursive: true, force: true, maxRetries: 25, retryDelay: 200 })
  }
  assert.equal(existsSync(home), false)
  const result = { event: 'native-inspector-accepted', nativeSha256: hashes[0], cliEntrySha256: hashes[1],
    observerSha256: hashes[2], runnerSha256: hashes[3], embeddedSha256: hashes[4], pythonSha256: hashes[5],
    nodeSha256: hashes[6], ...proof, privateDesktopIsInput: false, observerDesktopUnchanged: true,
    foregroundUnchanged: true, physicalInput: false, privateProfileRemoved: true, receiptDirectory: run }
  writeFileSync(join(run, 'inspector.result.json'), JSON.stringify(result, null, 2) + '\n', { flag: 'wx' })
  console.log(JSON.stringify(result))
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main()
