// Exercise the shipped Browser tools through Desktop or a built CLI and a loopback model.
import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { basename, dirname, isAbsolute, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { setTimeout as delay } from 'node:timers/promises'

const surface = process.argv[2] ?? 'desktop'
const packaged = surface === 'rust-native'
const nativeHost = packaged || surface === 'rust-desktop'
const hidden = nativeHost && process.env.HYDRA_DESKTOP_BROWSER_SMOKE_HIDDEN === '1'
const hiddenScreenshotError = 'Show the Agent tab before taking a screenshot'
const desktop = nativeHost || surface === 'desktop'
assert.ok(desktop || ['web', 'headless'].includes(surface))
if (desktop) assert.equal(process.platform, 'win32')
const nativeArguments = process.argv.slice(3)
if (packaged) assert.equal(nativeArguments.length, 1, 'Pass the packaged Desktop executable')
else if (nativeHost) assert.equal(nativeArguments.length, 3, 'Pass the Desktop executable, Rust Host executable and staged Web directory')
const owner = fileURLToPath(import.meta.url)
const ownerFile = '.hydra-browser-agent-smoke-owned'
const latestFailure = join(realpathSync(tmpdir()), '.hydra-browser-agent-latest-failure.json')
function checkLatestFailure() {
  if (!existsSync(latestFailure)) return false
  const retained = JSON.parse(readFileSync(latestFailure, 'utf8'))
  assert.equal(retained.owner, owner)
  const path = realpathSync(retained.path)
  assert.equal(dirname(path), realpathSync(tmpdir()))
  assert.ok(basename(path).startsWith('Hydra Browser Agent '))
  assert.equal(readFileSync(join(path, ownerFile), 'utf8'), owner)
  return path
}
if (packaged) checkLatestFailure()
const home = mkdtempSync(join(tmpdir(), 'Hydra Browser Agent '))
if (packaged) writeFileSync(join(home, ownerFile), owner)
const fixtureUser = join(home, 'fixture-user')
const dataHome = packaged ? join(fixtureUser, '.hydra') : home
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const cli = join(cwd, 'apps', 'cli', 'lib', 'bin.js')
const pageText = 'Hydra controlled Browser'
const pngHeader = Buffer.from('89504e470d0a1a0a', 'hex')
const calls = []
const readinessCalls = []
const cookieRequests = []
let readiness
let failure
let oldIndex
let hydraHost
let agentCookiePhase
let cookieRequest
let cookieNavigationPhase
let passed = false

function readyDocument(result, url) {
  const text = typeof result?.content === 'string' ? result.content
    : (result?.content ?? []).filter(part => part.type === 'text').map(part => part.text).join('\n')
  const prefix = 'Untrusted Browser observation:\n'
  const start = text.lastIndexOf(prefix)
  if (start !== -1) {
    const state = JSON.parse(text.slice(start + prefix.length).split('\n')[0])
    return state.url === url && state.settled === true && state.truncated === false
      && state.tabId > 0 && /<button> Apply/u.test(state.content) && state.content.includes('Value')
  }
  return text.includes('Snapshot captured at:') && text.includes('— ' + url + ' (complete)')
    && !/Page readiness timed out|Page observation failed/u.test(text)
    && /<button> Apply/u.test(text) && text.includes('Value')
}

const server = createServer(async (request, response) => {
  try {
    if (request.method === 'GET' && request.url === '/' + agentCookiePhase && agentCookiePhase !== undefined) {
      const persisted = (request.headers.cookie ?? '').split('; ').includes('hydra-agent=fixture')
      cookieRequests.push({ phase: agentCookiePhase, persisted })
      assert.equal(persisted, ['agent-cookie-read', 'agent-cookie-recover', 'agent-cookie-recover-read'].includes(agentCookiePhase), agentCookiePhase)
      cookieRequest = agentCookiePhase
      if (agentCookiePhase === 'agent-cookie-write') {
        response.setHeader('Set-Cookie', 'hydra-agent=fixture; Path=/; Max-Age=3600; HttpOnly; SameSite=Lax')
      }
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8', 'Cache-Control': 'no-store' })
        .end('<!doctype html><title>' + agentCookiePhase + '</title>')
      return
    }
    if (request.method === 'GET' && ['/agent', '/agent?new-document'].includes(request.url)) {
      response.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(
        '<!doctype html><title>Agent fixture</title><input id="value" aria-label="Value">'
        + '<button id="apply">Apply</button><output id="result">Pending</output>'
        + '<script>document.getElementById("apply").onclick = () => {'
        + ' document.getElementById("result").textContent = document.getElementById("value").value }</script>',
      )
      return
    }
    if (request.method !== 'POST' || !request.url.endsWith('/chat/completions')) {
      response.writeHead(404).end()
      return
    }
    const body = JSON.parse((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
    const toolTurn = body.tools?.some(tool => tool.function?.name === 'browser_navigate') === true
    const seq = calls.length
    const url = 'http://127.0.0.1:' + server.address().port + '/agent'
    const result = body.messages?.findLast(message => message.role === 'tool')
    if (toolTurn && seq === 4) {
      const snapshot = JSON.stringify(result)
      assert.ok(snapshot.includes(pageText), snapshot)
      const element = /\[(\d+)\]<button> Apply/u.exec(snapshot)
      assert.ok(element, snapshot)
      oldIndex = Number(element[1])
    }
    const actions = [
      ['browser_navigate', { url }],
      ['browser_type', { target: '#value', text: pageText }],
      ['browser_click', { target: '#apply' }],
      ['browser_snapshot', {}],
      ['browser_screenshot', { filename: 'native-agent-viewport.png' }],
      ['browser_navigate', { url: url + '?new-document' }],
      ['browser_snapshot', {}],
      ['browser_click', { index: oldIndex }],
    ]
    if (surface === 'desktop') {
      actions[9] = ['browser_open_tab', { url }]
      actions[11] = ['browser_snapshot', {}]
    }
    if (surface === 'web') actions[8] = ['browser_navigate', { url: hydraHost }]
    const nativeActions = [actions[0], actions[1], actions[2], actions[3], actions[5],
      ['browser_click', { index: oldIndex }], actions[6], undefined,
      ['browser_open_tab', { url }], undefined, ['browser_snapshot', {}], undefined,
      actions[4], ['browser_take_screenshot', {}]]
    if (toolTurn && agentCookiePhase !== undefined && cookieNavigationPhase === agentCookiePhase) {
      const deadline = Date.now() + 15_000
      while (cookieRequest !== agentCookiePhase && failure === undefined && Date.now() < deadline) await delay(100)
      if (failure !== undefined) throw failure
      assert.equal(cookieRequest, agentCookiePhase, 'The issued cookie navigation must reach its fixture before the model finishes')
    }
    let action = agentCookiePhase === undefined ? (toolTurn ? (nativeHost ? nativeActions : actions)[seq] : undefined)
      : toolTurn && cookieRequest !== agentCookiePhase ? ['browser_navigate', { url: new URL(agentCookiePhase, url).href }] : undefined
    let waiting = false
    if (toolTurn && agentCookiePhase === undefined && readiness !== undefined) {
      if (readyDocument(result, readiness.url)) readiness = undefined
      else {
        assert.ok(Date.now() < readiness.deadline && readinessCalls.length - readiness.first < 20,
          'Browser fixture document did not settle at ' + readiness.url + ': ' + JSON.stringify(result))
        assert.ok(body.tools.some(tool => tool.function?.name === 'browser_state'))
        await delay(100)
        action = ['browser_state', {}]
        readinessCalls.push(readiness.url)
        waiting = true
      }
    }
    if (toolTurn && agentCookiePhase === undefined && !waiting) {
      if (seq > 0) assert.ok(result, 'The next model turn must include the Browser result')
      if (seq === 2 || seq === 3) assert.match(JSON.stringify(result), /Entered text|Clicked element|Browser action completed/)
      if (seq === (nativeHost ? 13 : 5)) {
        if (hidden) assert.equal(result.content, hiddenScreenshotError)
        else assert.match(JSON.stringify(result), /Browser screenshot .*Mode: viewport/s)
        if (nativeHost && !hidden) {
          const path = /^Saved screenshot: (.+)\r?\n/u.exec(result.content)?.[1]
          assert.ok(path, JSON.stringify(result))
          assert.equal(basename(path), 'native-agent-viewport.png')
          assert.equal(realpathSync.native(dirname(dirname(path))), realpathSync.native(join(dataHome, 'browser-artifacts')))
          assert.deepEqual(readFileSync(path).subarray(0, 8), pngHeader)
        }
      }
      if (nativeHost && seq === 14) {
        const toolIndex = body.messages.findLastIndex(message => message.role === 'tool')
        if (hidden) {
          assert.equal(body.messages[toolIndex].content, hiddenScreenshotError)
          assert.equal(body.messages.some(message => Array.isArray(message.content)
            && message.content.some(part => part.type === 'image_url')), false)
          for (const root of ['browser-artifacts', 'attachments/v1']) {
            const path = join(dataHome, root)
            assert.equal(existsSync(path) && readdirSync(path, { recursive: true, withFileTypes: true })
              .some(entry => entry.isFile()), false, 'A denied hidden capture persisted image data')
          }
        } else {
          assert.match(body.messages[toolIndex].content, /Browser screenshot .*Mode: viewport/s)
          const image = body.messages[toolIndex + 1]
          assert.equal(image.role, 'user')
          assert.equal(image.content[0].text, 'Attached image(s) from tool result:')
          assert.equal(image.content[1].type, 'image_url')
          const data = image.content[1].image_url.url
          assert.ok(data.startsWith('data:image/png;base64,'))
          assert.deepEqual(Buffer.from(data.split(',')[1], 'base64').subarray(0, 8), pngHeader)
        }
      }
      if (seq === 7) {
        const element = /\[(\d+)\]<button> Apply/u.exec(JSON.stringify(result))
        assert.ok(element, JSON.stringify(result))
        assert.notEqual(Number(element[1]), oldIndex)
      }
      if (seq === (nativeHost ? 6 : 8)) assert.match(JSON.stringify(result), /Observe the page (again and select a visible element|and choose a current element)/)
      if (surface === 'web' && seq === 9) assert.match(JSON.stringify(result), /The Hydra Host address cannot be opened/)
      if (seq === (nativeHost ? 9 : 10)) assert.match(JSON.stringify(result), /The user took over this Browser/)
      if (seq === (nativeHost ? 11 : 12)) assert.match(JSON.stringify(result), /<button> Apply/)
      if (seq > 0) assert.doesNotMatch(JSON.stringify(result), /embedded browser exited|failed to start/i)
      if (action !== undefined) assert.ok(body.tools.some(tool => tool.function?.name === action[0]), action[0])
      calls.push(action?.[0] ?? 'done')
      if (action?.[0] === 'browser_navigate' && new URL(action[1].url).pathname === '/agent') {
        readiness = { url: action[1].url, deadline: Date.now() + 15_000, first: readinessCalls.length }
      }
    }
    if (agentCookiePhase !== undefined && action?.[0] === 'browser_navigate') cookieNavigationPhase = agentCookiePhase
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    const send = (delta, finish_reason) => response.write('data: ' + JSON.stringify({
      id: 'hydra-test', model: body.model, object: 'chat.completion.chunk', created: 0,
      choices: [{ index: 0, delta, finish_reason }],
    }) + '\n\n')
    if (action !== undefined) {
      const callId = agentCookiePhase === undefined
        ? 'agent-fixture-' + seq + (waiting ? '-ready-' + readinessCalls.length : '')
        : 'agent-fixture-' + agentCookiePhase
      send({ role: 'assistant', tool_calls: [{ index: 0, id: callId, type: 'function',
        function: { name: action[0], arguments: JSON.stringify(action[1]) } }] }, null)
      send({}, 'tool_calls')
    } else {
      const milestone = nativeHost && seq === 14 ? 'Hydra screenshot fixture finished'
        : seq === (nativeHost ? 9 : 10) ? 'Hydra agent paused'
        : seq === (nativeHost ? 11 : 12) ? 'Hydra agent resumed' : 'Hydra agent fixture finished'
      send({ role: 'assistant', content: toolTurn ? milestone : 'Browser fixture' }, null)
      send({}, 'stop')
    }
    response.end('data: [DONE]\n\n')
  } catch (error) {
    failure ??= error
    response.writeHead(500).end(String(error))
  }
})

async function runWeb(env) {
  const child = spawn(process.execPath, [cli, 'web', '--no-open', '--port', '0'], {
    cwd: home, env, stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true,
  })
  const exited = once(child, 'close')
  let output = ''
  child.stdout.setEncoding('utf8').on('data', chunk => { output += chunk })
  child.stderr.setEncoding('utf8').on('data', chunk => { output += chunk })
  const until = async (read, label) => {
    for (let count = 0; count < 200; count++) {
      if (failure !== undefined) throw failure
      const value = read()
      if (value !== undefined) return value
      if (child.exitCode !== null) break
      await delay(100)
    }
    throw new Error(label + '\n' + output)
  }
  try {
    const base = await until(() => /hydra web: (http:\/\/127\.0\.0\.1:\d+)/u.exec(output)?.[1], 'Web Host readiness')
    hydraHost = base
    const rpc = async (method, payload) => {
      const response = await fetch(base + '/api/' + method, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ type: 'client-request', rpcId: method, method, payload }),
        signal: AbortSignal.timeout(10_000),
      })
      const { result } = await response.json()
      assert.equal(result.ok, true, JSON.stringify(result))
      return result.value
    }
    const { sessionId } = await rpc('session.create', { projectless: true })
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    await rpc('session.prompt', {
      sessionId, mode: 'queue', content: [{ type: 'text', text: 'Test the integrated Browser.' }],
    })
    await until(() => calls.at(-1) === 'done' ? true : undefined, 'Web Browser tool results')
  } finally {
    child.kill()
    await exited
  }
}

try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const base = 'http://127.0.0.1:' + server.address().port
  if (packaged) {
    for (const path of [fixtureUser, join(fixtureUser, 'AppData', 'Roaming'), join(fixtureUser, 'AppData', 'Local')]) {
      mkdirSync(path, { recursive: true })
    }
  }
  const inherited = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !/KEY|SECRET|TOKEN|PASSWORD/iu.test(key)
    && !(packaged && /^(?:HYDRA_|HOME$|USERPROFILE$|APPDATA$|LOCALAPPDATA$|HOMEDRIVE$|HOMEPATH$)/iu.test(key))))
  const env = {
      ...inherited,
      ...(packaged ? {
        USERPROFILE: fixtureUser,
        HOME: fixtureUser,
        APPDATA: join(fixtureUser, 'AppData', 'Roaming'),
        LOCALAPPDATA: join(fixtureUser, 'AppData', 'Local'),
      } : { HYDRA_HOME: home }),
      HYDRA_AGENTS_HOME: join(home, '.agents'),
      TMP: home,
      TMPDIR: home,
      TEMP: home,
      HYDRA_TELEMETRY_DISABLED: '1',
      DEEPSEEK_API_KEY: 'hydra-local-fixture',
      DEEPSEEK_BASE_URL: base,
      HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/',
      HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent',
  }
  if (nativeHost) {
    // This Browser fixture uses conversation replies; title generation has separate model scenarios.
    mkdirSync(dataHome, { recursive: true })
    writeFileSync(join(dataHome, 'settings.yaml'), JSON.stringify({ plugins: { enabled: {
      'hydra-native:session-title-first-prompt-llm': false,
      'hydra-native:session-title-all-prompts-llm': false,
    } } }) + '\n')
    env.HYDRA_RUST_CHAT_FROM_SETTINGS = '1'
    env.HYDRA_RUST_CHAT_ENDPOINT = base + '/v1/chat/completions'
    env.HYDRA_RUST_CHAT_MODEL = 'fixture-text'
    env.HYDRA_DESKTOP_NODE = join(home, 'no-node.exe')
    env.HYDRA_DESKTOP_BROWSER_SMOKE_HIDDEN = hidden ? '1' : '0'
    for (const key of Object.keys(env)) if (/^path$/iu.test(key)) delete env[key]
    env.PATH = join(home, 'empty-path')
  }
  if (packaged) assert.ok(!Object.keys(env).some(key => /^hydra_home$/iu.test(key)))
  if (!desktop) {
    writeFileSync(join(home, 'settings.yaml'), 'browser-electron:\n  browserPermissions:\n    browsing: allow\n    downloads: block\n    uploads: block\n')
  }
  const args = packaged ? ['--smoke-browser']
    : nativeHost ? ['--rust-host', ...nativeArguments.slice(1).map(path => resolve(path)), '--smoke-browser']
    : surface === 'desktop' ? ['desktop', '--smoke-browser']
    : ['--profile', 'headless', 'Test the integrated Browser.']
  const executable = nativeHost ? resolve(nativeArguments[0]) : process.execPath
  const launchArgs = nativeHost ? args : [cli, ...args]
  const launch = overrides => promisify(execFile)(executable, launchArgs, {
    cwd: home, env: { ...env, ...overrides }, timeout: 90_000, windowsHide: true,
  })
  if (surface === 'web') await runWeb(env)
  else {
    const result = await launch(nativeHost ? { HYDRA_PERMISSION_MODE: 'danger-full-access' } : {})
    process.stdout.write(result.stdout)
    process.stderr.write(result.stderr)
    assert.match(result.stdout, desktop
      ? /native Browser pane navigated isolated tabs/
      : /Hydra agent fixture finished/)
  }
  if (failure !== undefined) throw failure
  console.log('Browser fixture confirmed both navigated documents before acting (' + readinessCalls.length + ' readiness reads)')
  assert.deepEqual(calls, nativeHost
    ? ['browser_navigate', 'browser_type', 'browser_click', 'browser_snapshot', 'browser_navigate', 'browser_click',
       'browser_snapshot', 'done', 'browser_open_tab', 'done', 'browser_snapshot', 'done',
       'browser_screenshot', 'browser_take_screenshot', 'done']
    : ['browser_navigate', 'browser_type', 'browser_click', 'browser_snapshot', 'browser_screenshot',
    'browser_navigate', 'browser_snapshot', 'browser_click', ...(surface === 'web' ? ['browser_navigate'] : []), 'done',
    ...(surface === 'desktop' ? ['browser_open_tab', 'done', 'browser_snapshot', 'done'] : [])])
  console.log(surface + ' Browser rejected an element index from the previous document' +
    (desktop ? ' and blocked tool calls during takeover' : ''))
  if (desktop) {
    for (const phase of ['agent-cookie-write', 'agent-cookie-read', 'agent-cookie-other']) {
      agentCookiePhase = phase
      const result = await launch({ HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: phase,
        ...(nativeHost ? { HYDRA_PERMISSION_MODE: 'workspace-write' } : {}) })
      if (failure !== undefined) throw failure
      assert.match(result.stdout, /native Browser pane navigated isolated tabs/)
      assert.equal(cookieRequest, phase)
    }
    console.log('Agent Browser reused the cookie after restart and isolated the other conversation')
    if (nativeHost) {
      const fixture = realpathSync.native(home)
      const agents = realpathSync.native(join(dataHome, 'desktop', 'browser', 'agent'))
      assert.equal(existsSync(join(dataHome, 'desktop-rust')), false)
      if (packaged) assert.equal(existsSync(join(dataHome, 'native-host')), false)
      const offset = relative(fixture, agents)
      assert.ok(offset !== '' && offset !== '..' && !offset.startsWith('..\\') && !offset.startsWith('../') && !isAbsolute(offset))
      const original = join(agents, createHash('sha256').update('native-cookie-owner').digest('hex'))
      const legacy = join(agents, '0123456789abcdef0123456789abcdef')
      assert.equal(dirname(original), agents)
      assert.equal(dirname(legacy), agents)
      assert.ok(lstatSync(original).isDirectory() && !lstatSync(original).isSymbolicLink())
      assert.equal(existsSync(legacy), false)
      for (let attempt = 0; ; attempt++) {
        try { renameSync(original, legacy); break } catch (error) {
          if (attempt >= 59 || !['EACCES', 'EBUSY', 'EPERM', 'ENOTEMPTY'].includes(error.code)) throw error
          await delay(100)
        }
      }
      assert.equal(existsSync(original), false)
      const recoveryDefault = join(agents, createHash('sha256').update('native-cookie-recovery').digest('hex'))
      const otherDefault = join(agents, createHash('sha256').update('native-cookie-recovery-other').digest('hex'))
      assert.equal(existsSync(recoveryDefault), false)
      for (const phase of ['agent-cookie-recover', 'agent-cookie-recover-read', 'agent-cookie-recover-other']) {
        agentCookiePhase = phase
        cookieRequest = undefined
        const result = await launch({ HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: phase, HYDRA_PERMISSION_MODE: 'workspace-write' })
        if (failure !== undefined) throw failure
        assert.match(result.stdout, /native Browser pane navigated isolated tabs/)
        assert.equal(cookieRequest, phase)
        assert.equal(existsSync(original), false, 'Recovery must not recreate the original chat profile')
        assert.equal(existsSync(recoveryDefault), false, 'The recovery chat must use its explicitly selected legacy profile')
        assert.ok(lstatSync(legacy).isDirectory() && !lstatSync(legacy).isSymbolicLink())
      }
      assert.ok(lstatSync(otherDefault).isDirectory(), 'The other chat must keep a separate default profile')
      console.log('Agent Browser restored a legacy login through its chooser, retained the claim after restart, and refused another chat')
    }
  }
  passed = true
} catch (error) {
  if (error.stderr) process.stderr.write(error.stderr)
  if (calls.length > 0) process.stderr.write('Browser fixture calls: ' + calls.join(', ') + '\n')
  if (readinessCalls.length > 0) process.stderr.write('Browser fixture readiness read count: ' + readinessCalls.length + '\n')
  if (agentCookiePhase !== undefined || cookieRequests.length > 0) {
    process.stderr.write('Browser fixture cookie state: ' + JSON.stringify({
      phase: agentCookiePhase ?? null,
      navigationIssued: agentCookiePhase !== undefined && cookieNavigationPhase === agentCookiePhase,
      reachedGet: [...new Set(cookieRequests.map(request => request.phase))],
    }) + '\n')
  }
  if (failure !== undefined) throw failure
  throw error
} finally {
  server.close()
  server.closeAllConnections()
  const fixture = realpathSync(home)
  assert.equal(dirname(fixture), realpathSync(tmpdir()))
  assert.ok(basename(fixture).startsWith('Hydra Browser Agent '))
  if (passed || !packaged) await rm(fixture, { recursive: true, force: true, maxRetries: 12, retryDelay: 200 })
  else {
    const previous = checkLatestFailure()
    if (previous !== false) await rm(previous, { recursive: true, force: true, maxRetries: 12, retryDelay: 200 })
    writeFileSync(latestFailure, JSON.stringify({ owner, path: fixture }) + '\n')
    console.error('Retained failed Browser fixture: ' + fixture)
  }
}
