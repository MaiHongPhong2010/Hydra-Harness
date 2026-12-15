// Exercise one extracted native installation with saved settings and a local model only.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, statSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { basename, dirname, isAbsolute, join, relative, sep } from 'node:path'
import { createInterface } from 'node:readline'

assert.equal(process.argv.length, 3, 'Usage: node native-release-smoke.mjs <package-directory>')
const installation = realpathSync(process.argv[2])
const descriptorPath = join(installation, 'hydra-native.json')
assert.ok(statSync(descriptorPath).size <= 32 * 1024)
const descriptor = JSON.parse(readFileSync(descriptorPath, 'utf8'))
assert.equal(descriptor.formatVersion, 1)
const suffix = process.platform === 'win32' ? '.exe' : ''
assert.equal(descriptor.desktop, 'hydra-desktop' + suffix)
assert.equal(descriptor.host, 'hydra-harness' + suffix)
function member(name, directory) {
  assert.equal(typeof name, 'string')
  const path = realpathSync(join(installation, name))
  const child = relative(installation, path)
  assert.ok(child !== '' && !isAbsolute(child) && child !== '..' && !child.startsWith('..' + sep))
  assert.equal(statSync(path).isDirectory(), directory)
  return path
}
const desktop = member(descriptor.desktop, false)
const host = member(descriptor.host, false)
const frontend = member(descriptor.frontend, true)
assert.ok(statSync(join(frontend, 'index.html')).isFile())
assert.notEqual(desktop, host)

const temporary = realpathSync(tmpdir())
const root = mkdtempSync(join(temporary, 'Hydra Native Release '))
const user = join(root, 'user')
const profile = join(user, '.hydra')
const work = join(root, 'work')
const emptyPath = join(root, 'empty-path')
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  !/KEY|SECRET|TOKEN|PASSWORD/iu.test(key)
  && !/^(?:HYDRA_|HOME$|USERPROFILE$|APPDATA$|LOCALAPPDATA$|PATH$|TMP$|TEMP$|TMPDIR$|NODE_OPTIONS$|NODE_PATH$)/iu.test(key)))
Object.assign(env, {
  HOME: user, USERPROFILE: user, APPDATA: join(user, 'AppData', 'Roaming'), LOCALAPPDATA: join(user, 'AppData', 'Local'),
  TMP: root, TEMP: root, TMPDIR: root, PATH: emptyPath, NO_PROXY: '127.0.0.1,localhost',
  HYDRA_AGENTS_HOME: join(root, 'empty-agents'), HYDRA_TELEMETRY_DISABLED: '1', HYDRA_RUST_CHAT_FROM_SETTINGS: '1',
  HYDRA_DESKTOP_NODE: join(root, 'missing-node'), HYDRA_DESKTOP_CLI_ENTRY: join(root, 'missing-cli.js'),
})
assert.ok(!Object.keys(env).some(key => /^hydra_home$/iu.test(key)))

const active = new Set()
const expired = Symbol('deadline')
async function bounded(promise, milliseconds) {
  let timer
  try {
    return await Promise.race([promise, new Promise(resolve => { timer = setTimeout(() => resolve(expired), milliseconds) })])
  } finally { clearTimeout(timer) }
}
function launch(executable, args) {
  const child = spawn(executable, args, { cwd: work, env, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
  const process = { child, stdout: '', stderr: '', overflow: false }
  active.add(process)
  let spawnError
  child.once('error', error => { spawnError = error.code })
  child.stdin.on('error', error => { process.inputError = error.code })
  for (const field of ['stdout', 'stderr']) child[field].setEncoding('utf8').on('data', text => {
    if (process.overflow) return
    if (Buffer.byteLength(process.stdout + process.stderr + text) > 2 * 1024 * 1024) {
      process.overflow = true
      child.kill('SIGKILL')
    } else process[field] += text
  })
  process.done = new Promise(resolve => child.once('close', (exitCode, signal) => {
    active.delete(process)
    resolve({ exitCode, signal, spawnError, inputError: process.inputError })
  }))
  process.stop = async () => {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM')
    let outcome = await bounded(process.done, 5000)
    if (outcome === expired) {
      child.kill('SIGKILL')
      outcome = await bounded(process.done, 5000)
    }
    assert.notEqual(outcome, expired, 'Owned native process did not exit after termination')
    return outcome
  }
  process.wait = async label => {
    let outcome = await bounded(process.done, 30_000)
    if (outcome === expired) {
      outcome = await process.stop()
      throw Object.assign(new Error(label + ' timed out: ' + JSON.stringify(outcome)), { ...outcome, timedOut: true })
    }
    assert.equal(process.overflow, false, label + ' exceeded its output budget')
    return { ...outcome, timedOut: false, stdout: process.stdout, stderr: process.stderr }
  }
  return process
}
async function command(executable, args, label) {
  const process = launch(executable, args)
  process.child.stdin.end()
  return process.wait(label)
}
function success(outcome, label) {
  assert.equal(outcome.exitCode, 0, label + ': ' + JSON.stringify(outcome))
  assert.equal(outcome.timedOut, false)
  assert.equal(outcome.signal, null)
}
function peer(mode) {
  const process = launch(host, [mode])
  const input = createInterface({ input: process.child.stdout })[Symbol.asyncIterator]()
  return {
    process,
    send(id, method, params) { process.child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n') },
    async frame() {
      const line = await bounded(input.next(), 15_000)
      if (line === expired) throw Object.assign(new Error(mode + ' response timed out'), { timedOut: true })
      assert.equal(line.done, false, mode + ' closed before a response: ' + process.stderr)
      const frame = JSON.parse(line.value)
      assert.equal(frame.jsonrpc, '2.0')
      return frame
    },
    async request(id, method, params) {
      this.send(id, method, params)
      while (true) {
        const frame = await this.frame()
        if (frame.id === id) return frame
        assert.equal(typeof frame.method, 'string')
      }
    },
    async close() {
      process.child.stdin.end()
      const outcome = await process.wait(mode + ' EOF')
      success(outcome, mode)
      assert.equal(outcome.stderr, '')
    },
  }
}

const HEADLESS = 'Make the release note.'
const SDK = 'Continue the saved release note.'
const ACP = 'Run the release ACP check.'
const note = 'native release fixture\n'
const notePath = join(work, 'release-note.txt')
const outside = join(root, 'outside-refused.txt')
const requests = []
let modelFailure
const model = createServer(async (request, response) => {
  try {
    assert.equal(request.method, 'POST')
    assert.equal(request.url, '/v1/chat/completions')
    assert.equal(request.headers.authorization, 'Bearer native-release-local-key')
    const body = JSON.parse((await Array.fromAsync(request)).map(chunk => chunk.toString()).join(''))
    assert.equal(body.model, 'release-text')
    assert.equal(body.max_tokens, 256)
    const text = body.messages.findLast(message =>
      message.role === 'user' && [HEADLESS, SDK, ACP].includes(message.content))?.content
    const tool = body.messages.findLast(message => message.role === 'tool')
    const index = requests.length
    requests.push(body)
    let delta
    let reason = 'stop'
    if (index === 0 || index === 1) {
      assert.equal(text, HEADLESS)
      assert.ok(body.tools.some(tool => tool.function?.name === 'write'))
      if (index === 1) {
        assert.equal(tool.tool_call_id, 'release-write')
        assert.equal(readFileSync(notePath, 'utf8'), note)
      }
      const args = index === 0 ? { file_path: 'release-note.txt', content: note } : { file_path: outside, content: 'must be refused' }
      delta = { tool_calls: [{ index: 0, id: index === 0 ? 'release-write' : 'release-outside', type: 'function', function: { name: 'write', arguments: JSON.stringify(args) } }] }
      reason = 'tool_calls'
    } else {
      assert.equal(readFileSync(notePath, 'utf8'), note)
      assert.equal(existsSync(outside), false)
      if (index === 2) {
        assert.equal(text, HEADLESS)
        assert.equal(tool.tool_call_id, 'release-outside')
        delta = { content: 'Release note saved.' }
      } else if (index === 3) {
        assert.equal(text, SDK)
        assert.ok(body.messages.some(message => message.role === 'assistant' && message.content === 'Release note saved.'))
        assert.ok(body.messages.some(message => message.role === 'tool' && message.tool_call_id === 'release-write'))
        delta = { content: 'SDK resumed the saved note.' }
      } else {
        assert.equal(index, 4)
        assert.equal(text, ACP)
        delta = { content: 'ACP release check complete.' }
      }
    }
    response.writeHead(200, { 'Content-Type': 'text/event-stream' })
    response.end('data: ' + JSON.stringify({ choices: [{ index: 0, delta, finish_reason: reason }] }) + '\n\ndata: [DONE]\n\n')
  } catch (error) {
    modelFailure ??= error
    response.writeHead(500).end('{}')
  }
})

let rpcId = 0
async function rpc(origin, method, payload) {
  const response = await fetch(origin + '/api/' + method, {
    method: 'POST', headers: { 'Content-Type': 'application/json', Origin: origin },
    body: JSON.stringify({ type: 'client-request', rpcId: 'release-' + (++rpcId), method, payload }),
    signal: AbortSignal.timeout(15_000),
  })
  assert.equal(response.status, 200)
  const { result } = await response.json()
  assert.equal(result.ok, true, JSON.stringify(result))
  return result.value
}
async function web() {
  const process = launch(host, ['web', '--no-open', '--port', '0'])
  const lines = createInterface({ input: process.child.stdout })[Symbol.asyncIterator]()
  const first = await bounded(lines.next(), 15_000)
  if (first === expired) throw Object.assign(new Error('Web readiness timed out'), { timedOut: true })
  assert.equal(first.done, false, process.stderr)
  const origin = /^hydra web: (http:\/\/127\.0\.0\.1:\d+)$/u.exec(first.value)?.[1]
  assert.ok(origin, first.value)
  const response = await fetch(origin, { signal: AbortSignal.timeout(15_000) })
  assert.equal(response.status, 200)
  const html = await response.text()
  assert.match(html, /<html\b/iu)
  const script = /<script\b[^>]*\bsrc=["']([^"']+)["']/iu.exec(html)?.[1]
  assert.ok(script, 'Packaged frontend must reference its client asset')
  const asset = new URL(script, origin)
  assert.equal(asset.origin, origin)
  const client = await fetch(asset, { signal: AbortSignal.timeout(15_000) })
  assert.equal(client.status, 200)
  assert.match(client.headers.get('content-type'), /javascript/iu)
  assert.ok((await client.text()).length > 0)
  const description = await rpc(origin, 'host.describe', {})
  assert.equal(realpathSync(description.home), realpathSync(user))
  return { process, origin }
}
async function history(origin, sessionId) {
  const value = await rpc(origin, 'session.history', { sessionId, maxMessages: 500 })
  const events = value.events.map(row => row.event)
  for (const event of events.filter(event => event.type === 'request/header')) {
    assert.equal(event.data.header.config.provider, 'native-release-fixture')
    assert.equal(event.data.header.config.model, 'release-text')
  }
  return events
}
function assistant(events) {
  return events.filter(event => event.type === 'assistant/message').map(event =>
    event.data.message.content.filter(block => block.type === 'text').map(block => block.text).join('')).filter(Boolean)
}

try {
  for (const path of [profile, work, emptyPath, join(user, 'AppData', 'Roaming'), join(user, 'AppData', 'Local')]) mkdirSync(path, { recursive: true })
  model.listen(0, '127.0.0.1')
  await once(model, 'listening')
  const base = 'http://127.0.0.1:' + model.address().port + '/v1'
  writeFileSync(join(profile, 'settings.yaml'), JSON.stringify({
    'llm-pi-ai': { providers: { 'native-release-fixture': { api: 'openai-completions', baseURL: base,
      apiKeyEnv: 'NATIVE_RELEASE_KEY', models: [{ id: 'release-text', input: ['text'], maxTokens: 256 }],
      retryPolicy: { mode: 'normal', maxRetries: 0 } } } },
    'agent-default-model': { provider: 'native-release-fixture', model: 'release-text' },
    plugins: { enabled: { 'hydra-native:session-title-first-prompt-llm': false, 'hydra-native:session-title-all-prompts-llm': false } },
    'compaction-basic': { auto: false }, permission: { defaultPreset: 'workspace-write' }, tools: { mode: 'native' },
  }) + '\n', { mode: 0o600 })
  writeFileSync(join(profile, '.credentials.yaml'), JSON.stringify({ version: 1, refs: { NATIVE_RELEASE_KEY: 'native-release-local-key' } }) + '\n', { mode: 0o600 })
  const invalid = await command(host, ['web', '--no-open', '--port', '70000'], 'Invalid Web port')
  assert.notEqual(invalid.exitCode, 0)
  assert.equal(invalid.timedOut, false)
  assert.equal(invalid.signal, null)
  assert.match(invalid.stderr, /invalid value/u)
  assert.equal(invalid.stdout, '')
  assert.equal(existsSync(join(profile, '.hydra-rust-chat')), false)
  assert.equal(requests.length, 0)
  const shell = await command(desktop, ['--smoke'], 'Desktop default package')
  success(shell, 'Desktop default package')
  assert.equal(shell.stdout.trim(), 'hydra desktop rust: native Host HTTP 200 and clean shutdown')
  const headless = await command(host, ['--profile', 'headless', HEADLESS], 'Native Headless')
  success(headless, 'Native Headless')
  assert.equal(headless.stderr, '')
  assert.equal(headless.stdout, 'Release note saved.\n')
  assert.equal(readFileSync(notePath, 'utf8'), note)
  assert.equal(existsSync(outside), false)
  const firstWeb = await web()
  const sessions = await rpc(firstWeb.origin, 'session.list', {})
  assert.equal(sessions.items.length, 1)
  const sessionId = sessions.items[0].sessionId
  const initial = await history(firstWeb.origin, sessionId)
  assert.equal(initial.find(event => event.type === 'tool/result' && event.data.message.source.callId === 'release-write').data.message.content[0].isError, false)
  assert.equal(initial.find(event => event.type === 'tool/result' && event.data.message.source.callId === 'release-outside').data.message.content[0].isError, true)
  assert.deepEqual(assistant(initial), ['Release note saved.'])
  await firstWeb.process.stop()

  const sdk = peer('jsonrpc')
  const initialized = await sdk.request(1, 'initialize', { cwd: work })
  assert.equal(initialized.result.serverInfo.name, 'hydra-harness-sdk-runtime')
  sdk.send(2, 'session/prompt', { sessionId, contentBlocks: [{ type: 'text', text: SDK }] })
  const sdkEvents = []
  let admitted = false
  let idle = false
  while (!admitted || !idle) {
    const frame = await sdk.frame()
    if (frame.id === 2) {
      assert.ok(!frame.error, JSON.stringify(frame))
      assert.equal(typeof frame.result.messageId, 'string')
      admitted = true
    } else if (frame.method === 'session.event') sdkEvents.push(frame.params.event)
    else if (frame.method === 'session.status' && frame.params.sessionId === sessionId) idle = frame.params.status === 'idle'
    else assert.fail(JSON.stringify(frame))
  }
  assert.equal(sdkEvents.find(event => event.type === 'turn/end').data.reason.kind, 'completed')
  assert.deepEqual(assistant(sdkEvents), ['SDK resumed the saved note.'])
  assert.deepEqual((await sdk.request(3, 'shutdown', null)).result, {})
  await sdk.close()

  const acp = peer('acp')
  assert.equal((await acp.request(1, 'initialize', { protocolVersion: 0, clientCapabilities: {} })).error.code, -32602)
  const handshake = await acp.request(2, 'initialize', { protocolVersion: 1, clientCapabilities: {} })
  assert.equal(handshake.result.agentInfo.name, 'hydra-harness-acp')
  const loadSession = handshake.result.agentCapabilities.loadSession
  assert.equal(typeof loadSession, 'boolean')
  let acpSession = sessionId
  if (loadSession) assert.ok(!(await acp.request(3, 'session/load', { sessionId, cwd: work, mcpServers: [] })).error)
  else {
    assert.equal((await acp.request(3, 'session/load', { sessionId, cwd: work, mcpServers: [] })).error.code, -32601)
    acpSession = (await acp.request(4, 'session/new', { cwd: work, mcpServers: [] })).result.sessionId
    assert.equal(typeof acpSession, 'string')
  }
  acp.send(5, 'session/prompt', { sessionId: acpSession, prompt: [{ type: 'text', text: ACP }] })
  let acpText = ''
  while (true) {
    const frame = await acp.frame()
    if (frame.id === 5) { assert.equal(frame.result.stopReason, 'end_turn'); break }
    assert.equal(frame.method, 'session/update')
    assert.equal(frame.params.sessionId, acpSession)
    if (frame.params.update.sessionUpdate === 'agent_message_chunk') acpText += frame.params.update.content.text
  }
  assert.equal(acpText, 'ACP release check complete.')
  await acp.close()

  const reopened = await web()
  const after = await rpc(reopened.origin, 'session.list', {})
  assert.ok(after.items.some(item => item.sessionId === sessionId))
  assert.ok(after.items.some(item => item.sessionId === acpSession))
  const saved = await history(reopened.origin, sessionId)
  assert.ok(assistant(saved).includes('SDK resumed the saved note.'))
  assert.ok(assistant(await history(reopened.origin, acpSession)).includes(acpText))
  assert.equal(readFileSync(notePath, 'utf8'), note)
  assert.equal(existsSync(outside), false)
  await reopened.process.stop()
  if (modelFailure) throw modelFailure
  assert.equal(requests.length, 5)
  assert.equal(existsSync(join(profile, 'native-host')), false)
  assert.equal(existsSync(join(profile, 'desktop-rust')), false)
  const transcript = [
    shell.stdout.trim(), headless.stdout.trim(), 'write: ' + JSON.stringify(readFileSync(notePath, 'utf8')),
    'policy: outside write refused', assistant(sdkEvents)[0], acpText,
    'ACP loadSession: ' + loadSession, 'Web: packaged frontend and durable chats reopened',
  ].join('\n') + '\n'
  assert.equal(transcript, readFileSync(new URL('./snapshots/native-release.txt', import.meta.url), 'utf8'))
  process.stdout.write(transcript)
} finally {
  const outcomes = await Promise.allSettled([...active].map(process => process.stop()))
  model.closeAllConnections()
  if (model.listening) await new Promise((resolve, reject) => model.close(error => error ? reject(error) : resolve()))
  for (const outcome of outcomes) if (outcome.status === 'rejected') throw outcome.reason
  const owned = realpathSync(root)
  assert.equal(dirname(owned), temporary)
  assert.ok(basename(owned).startsWith('Hydra Native Release '))
  await rm(owned, { recursive: true, force: true, maxRetries: 12, retryDelay: 200 })
}
