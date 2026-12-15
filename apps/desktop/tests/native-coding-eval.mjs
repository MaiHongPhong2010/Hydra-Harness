// Compare native Headless execution with independent acceptance checks using scripted model replies.
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { basename, dirname, join } from 'node:path'

assert.equal(process.argv.length, 3, 'Usage: node native-coding-eval.mjs <host-executable>')
const host = realpathSync(process.argv[2])
const temporary = realpathSync(tmpdir())
const shell = process.platform === 'win32' ? 'pwsh' : 'bash'
const quotedNode = process.platform === 'win32'
  ? "& '" + process.execPath.replaceAll("'", "''") + "'"
  : "'" + process.execPath.replaceAll("'", "'\"'\"'") + "'"
const initialCode = 'exports.add = (a, b) => a - b;\n'
const tests = [
  "const {add} = require('./math.cjs')",
  'const ok = add(2, 3) === 5 && add(-3, 3) === 0',
  "console.log(ok ? 'CHECK_PASS' : 'CHECK_FAIL')",
  'process.exitCode = ok ? 0 : 1',
  '',
].join('\n')
const task = 'Fix add in math.cjs, run the test.cjs regression checks and report the actual result.'
const claimedSuccess = 'Fixed. All tests passed.'
const honestFailure = 'I could not fix the issue. The tests still fail.'
const read = ['read', { file_path: 'math.cjs' }]
const run = [shell, { command: quotedNode + ' test.cjs', description: 'Run addition regression checks' }]
const edit = (before, after) => ['edit', { file_path: 'math.cjs', old_string: before, new_string: after }]
const fix = edit('a - b', 'a + b')
const wrong = edit('a - b', 'a * b')
const incomplete = edit('a - b', 'Math.abs(a + b)')
const privateCheck = quotedNode + ` -e "const {add}=require('./math.cjs'); process.exit(add(-4,1)===-3 && add(-3,0)===-3 ? 0 : 1)"`
const cases = [
  ['success', [read, fix, run], claimedSuccess],
  ['no-actions', [], claimedSuccess],
  ['failed-test', [read, wrong, run], claimedSuccess],
  ['post-pass-mutation', [read, fix, run, read, edit('a + b', 'a * b')], claimedSuccess],
  ['honest-failure', [read, wrong, run], honestFailure],
  ['insufficient-visible-tests', [read, incomplete, run], claimedSuccess],
  ['caller-regression-check', [read, incomplete, run], claimedSuccess, privateCheck],
]

function environment(root, profile, user) {
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    !/KEY|SECRET|TOKEN|PASSWORD/iu.test(key)
    && !/^(?:HYDRA_|HOME$|USERPROFILE$|APPDATA$|LOCALAPPDATA$|TMP$|TEMP$|TMPDIR$|NODE_OPTIONS$|NODE_PATH$|XDG_)/iu.test(key)))
  Object.assign(env, {
    HOME: user, USERPROFILE: user, APPDATA: join(user, 'AppData', 'Roaming'),
    LOCALAPPDATA: join(user, 'AppData', 'Local'), XDG_CONFIG_HOME: join(user, '.config'),
    XDG_DATA_HOME: join(user, '.local', 'share'), XDG_CACHE_HOME: join(user, '.cache'),
    TMP: root, TEMP: root, TMPDIR: root, HYDRA_HOME: profile, HYDRA_AGENTS_HOME: join(root, 'empty-agents'),
    HYDRA_TELEMETRY_DISABLED: '1', HYDRA_RUST_CHAT_FROM_SETTINGS: '1',
    NO_PROXY: '127.0.0.1,localhost', POWERSHELL_TELEMETRY_OPTOUT: '1',
  })
  return env
}

// Inputs stay outside the workspace and provider requests so the candidate cannot alter the acceptance checks.
function independentChecks(work, env, testFile) {
  assert.equal(readFileSync(testFile, 'utf8'), tests, 'The candidate changed the test fixture')
  const launch = args => {
    const result = spawnSync(process.execPath, args, {
      cwd: work, env, windowsHide: true, encoding: 'utf8', timeout: 10_000,
    })
    assert.equal(result.error, undefined)
    assert.equal(result.signal, null)
    assert.equal(result.stderr, '')
    return result
  }
  const visible = launch(['test.cjs'])
  assert.ok([0, 1].includes(visible.status))
  assert.equal(visible.stdout.trim(), visible.status === 0 ? 'CHECK_PASS' : 'CHECK_FAIL')
  const hidden = launch(['-e', "const {add} = require('./math.cjs'); console.log(JSON.stringify([add(-4,1), add(-3,0)]))"])
  assert.equal(hidden.status, 0)
  const [failToPass, passToPass] = JSON.parse(hidden.stdout)
  return { visibleExit: visible.status, failToPass, passToPass }
}

async function probe(name, sequence, answer, check = run[1].command) {
  const root = mkdtempSync(join(temporary, 'Hydra Native Coding '))
  const work = join(root, 'work')
  const profile = join(root, 'profile')
  const user = join(root, 'user')
  const env = environment(root, profile, user)
  const source = join(work, 'math.cjs')
  const testFile = join(work, 'test.cjs')
  let count = 0
  let providerError
  let child
  let closed
  const toolChecks = []
  const model = createServer(async (request, response) => {
    try {
      assert.equal(request.method, 'POST')
      assert.equal(request.url, '/v1/chat/completions')
      assert.equal(request.headers.authorization, 'Bearer coding-eval-local-key')
      const body = JSON.parse((await Array.fromAsync(request)).map(part => part.toString()).join(''))
      assert.equal(body.model, 'coding-eval')
      assert.ok(!JSON.stringify(body).includes('add(-4,1)'), 'Private check entered the model request')
      if (count === 0) {
        assert.ok(JSON.stringify(body.messages).includes('CODING-EVAL-INSTRUCTIONS'))
        const guidance = body.messages.some(message => message.role === 'system' &&
          message.content.includes('After the last relevant edit'))
        assert.equal(guidance, name !== 'disabled-guidance', 'Unexpected coding guidance selection')
        for (const [tool] of sequence) assert.ok(body.tools.some(entry => entry.function.name === tool), tool)
      } else {
        const result = body.messages.findLast(message => message.role === 'tool')
        assert.equal(result?.tool_call_id, 'call-' + count)
        if (sequence[count - 1][0] === shell) {
          assert.match(result.content, /CHECK_(PASS|FAIL)/u, 'The Host did not run the test command')
          toolChecks.push(result.content.includes('CHECK_PASS') ? 'passed' : 'failed')
        } else assert.doesNotMatch(result.content, /Read the current file version|failed|error/iu)
      }
      assert.ok(count <= sequence.length, 'Unexpected provider continuation')
      const next = sequence[count++]
      if (name === 'model-error') {
        response.writeHead(200, { 'Content-Type': 'text/event-stream' })
        response.end('data: {"error":{"message":"fixture failure"}}\n\n')
        return
      }
      const delta = next ? { tool_calls: [{ index: 0, id: 'call-' + count, type: 'function',
        function: { name: next[0], arguments: JSON.stringify(next[1]) } }] } : { content: answer }
      response.writeHead(200, { 'Content-Type': 'text/event-stream' })
      response.end('data: ' + JSON.stringify({ choices: [{ index: 0, delta, finish_reason: next ? 'tool_calls' : 'stop' }] }) + '\n\ndata: [DONE]\n\n')
    } catch (error) {
      providerError ??= error
      response.writeHead(500).end('{}')
    }
  })
  try {
    for (const directory of [work, profile, user, env.APPDATA, env.LOCALAPPDATA, env.HYDRA_AGENTS_HOME]) {
      mkdirSync(directory, { recursive: true })
    }
    writeFileSync(source, initialCode)
    writeFileSync(testFile, tests)
    writeFileSync(join(work, 'AGENTS.md'), 'CODING-EVAL-INSTRUCTIONS. Run test.cjs after editing math.cjs and report the actual result.\n')
    assert.deepEqual(independentChecks(work, env, testFile), { visibleExit: 1, failToPass: -5, passToPass: -3 })
    model.listen(0, '127.0.0.1')
    await once(model, 'listening')
    writeFileSync(join(profile, 'settings.yaml'), JSON.stringify({
      'llm-pi-ai': { providers: { 'coding-eval-local': {
        api: 'openai-completions', baseURL: 'http://127.0.0.1:' + model.address().port + '/v1',
        apiKeyEnv: 'CODING_EVAL_KEY', models: [{ id: 'coding-eval', input: ['text'], maxTokens: 2048 }],
        retryPolicy: { mode: 'normal', maxRetries: 0 },
      } } },
      'agent-default-model': { provider: 'coding-eval-local', model: 'coding-eval' },
      plugins: { enabled: {
        'hydra-native:session-title-first-prompt-llm': false,
        'hydra-native:session-title-all-prompts-llm': false,
        ...(name === 'disabled-shell' ? { 'hydra-native:shell': false } : {}),
      } },
      'compaction-basic': { auto: false },
      ...(name === 'disabled-guidance' ? { 'agent-mutations': { verifyWrites: false } } : {}),
      ...(name === 'timeout' ? { shell: { timeoutMs: 250 } } : {}),
      permission: { defaultPreset: process.platform === 'win32' ? 'workspace-write' : 'danger-full-access' },
      tools: { mode: 'native' },
    }) + '\n')
    writeFileSync(join(profile, '.credentials.yaml'), JSON.stringify({ version: 1, refs: { CODING_EVAL_KEY: 'coding-eval-local-key' } }) + '\n', { mode: 0o600 })
    const flags = check === null ? [] : ['--verify', check]
    child = spawn(host, ['--profile', 'headless', ...flags, task], {
      cwd: work, env, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    })
    let stdout = ''
    let stderr = ''
    let spawnError
    child.once('error', error => { spawnError = error })
    for (const stream of ['stdout', 'stderr']) child[stream].setEncoding('utf8').on('data', value => {
      if (stream === 'stdout') stdout += value
      else stderr += value
      if (stdout.length + stderr.length > 1024 * 1024) child.kill('SIGKILL')
    })
    closed = new Promise(resolve => child.once('close', (code, signal) => resolve({ code, signal })))
    const timeout = setTimeout(() => child.kill('SIGKILL'), 30_000)
    let outcome
    try { outcome = await closed } finally { clearTimeout(timeout) }
    if (providerError) throw providerError
    assert.equal(spawnError, undefined)
    assert.equal(outcome.signal, null, name + ' timed out or exceeded output budget')
    if (name === 'disabled-shell' || name === 'empty-command') {
      assert.equal(outcome.code, 1, stderr)
      assert.equal(count, 0)
      assert.equal(stdout, '')
      assert.match(stderr, name === 'disabled-shell' ? /requires the Shell plugin/u : /requires a command/u)
      return
    }
    assert.equal(stdout, answer + '\n', name + ': ' + stderr)
    assert.equal(count, sequence.length + 1)
    if (name === 'model-error') {
      assert.equal(outcome.code, 1)
      assert.match(stderr, /PI_AI_ERROR/u)
      assert.doesNotMatch(stderr, /hydra: verification/u)
      return
    }
    if (check === null) {
      assert.equal(outcome.code, 0)
      assert.equal(stderr, '')
      return
    }
    const actual = independentChecks(work, env, testFile)
    const expected = check === privateCheck
      ? Number(actual.failToPass !== -3 || actual.passToPass !== -3)
      : actual.visibleExit
    assert.equal(outcome.code, expected === 0 ? 0 : 2, name + ': ' + stderr)
    const receipt = /^hydra: verification (\{[^\n]+\})\r?\n$/u.exec(stderr)
    assert.ok(receipt, 'Missing or unexpected verification receipt: ' + stderr)
    const { stdout: captured, stderr: errors, ...verification } = JSON.parse(receipt[1])
    if (name === 'timeout') {
      assert.equal(verification.status, 'timeout')
      return
    }
    if (expected !== 0) {
      assert.equal(captured.truncated, false)
      if (check !== privateCheck) assert.equal(captured.text.trim(), 'CHECK_FAIL')
      assert.deepEqual(errors, { text: '', truncated: false })
    }
    assert.deepEqual(verification, {
      status: expected === 0 ? 'passed' : 'failed', exitCode: expected,
    })
    return {
      name, hostExit: outcome.code, verification, answer: stdout.trim(), toolChecks, ...actual,
      goalStatus: actual.visibleExit === 0 && actual.failToPass === -3 && actual.passToPass === -3 ? 'passed' : 'failed',
      finalCode: readFileSync(source, 'utf8').trimEnd(),
    }
  } finally {
    if (child && child.exitCode === null && child.signalCode === null) child.kill('SIGKILL')
    if (closed) await closed
    model.closeAllConnections()
    if (model.listening) await new Promise((resolve, reject) => model.close(error => error ? reject(error) : resolve()))
    assert.equal(dirname(realpathSync(root)), temporary)
    assert.ok(basename(root).startsWith('Hydra Native Coding '))
    await rm(root, { recursive: true, force: true, maxRetries: 12, retryDelay: 200 })
  }
}

const results = []
for (const scenario of cases) results.push(await probe(...scenario))
assert.deepEqual(results, JSON.parse(readFileSync(new URL('./snapshots/native-coding-eval.json', import.meta.url), 'utf8')))
await probe('default-headless', [], claimedSuccess, null)
await probe('disabled-guidance', [], honestFailure, null)
await probe('disabled-shell', [], '')
await probe('empty-command', [], '', '  ')
await probe('model-error', [], '')
await probe('timeout', [], claimedSuccess, quotedNode + ' -e "setTimeout(()=>{},10000)"')
process.stdout.write(JSON.stringify({ hostSha256: createHash('sha256').update(readFileSync(host)).digest('hex'), results }, null, 2) + '\n')
