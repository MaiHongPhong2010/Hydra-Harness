// Run the WSL shell command and both bootstrap paths with the built Linux Host.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { access, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'

const entry = process.env.HYDRA_TEST_CLI_ENTRY ?? fileURLToPath(new URL('../../cli/lib/bin.js', import.meta.url))
const supervisor = await readFile(new URL('../src/host.rs', import.meta.url), 'utf8')
const wsl = await readFile(new URL('../src/wsl_host.rs', import.meta.url), 'utf8')
const prelude = await readFile(new URL('../src/wsl_host_bootstrap.js', import.meta.url), 'utf8')
const smoke = await readFile(new URL('../src/wsl_smoke_bootstrap.js', import.meta.url), 'utf8')
const bootstrap = supervisor.match(/NODE_BOOTSTRAP: &str = r#"([\s\S]*?)"#;/u)?.[1]
const start = wsl.match(/START: &str = r#"([\s\S]*?)"#;/u)?.[1]
const terminal = wsl.match(/TERMINAL: &str = r#"([\s\S]*?)"#;/u)?.[1]
const preflight = wsl.match(/PREFLIGHT: &str = "([^"]+)";/u)?.[1]
assert.ok(bootstrap, 'expected the Rust Host bootstrap')
assert.ok(start, 'expected the Rust WSL shell command')
assert.ok(terminal, 'expected the Rust WSL terminal command')
assert.ok(preflight, 'expected the Rust WSL runtime preflight')
await access(entry)

const root = await mkdtemp(join(tmpdir(), 'hydra-wsl-fixture-'))
const temp = join(root, 'tmp')
const profile = join(temp, 'hydra-wsl-smoke-' + randomUUID())
const workspaceName = 'Workspace # tiếng Việt'
const workspace = join(profile, workspaceName)
const originalHome = join(root, 'must-stay-uncreated')
const home = join(root, 'Linux home tiếng Việt')
const persistent = join(home, '.hydra', 'desktop-host')
const path = join(root, 'test bin')
const binary = join(path, 'hydra')
const proofPath = '/_hydra/desktop-instance'
const signal = AbortSignal.timeout(60_000)
try {
  await Promise.all([mkdir(temp), mkdir(home), mkdir(path)])
  await symlink(process.execPath, join(path, 'node'))
  await writeFile(join(path, 'zenity'), '#!/bin/sh\nexit 99\n', { mode: 0o700 })
  const env = {
    ...process.env, HOME: home, TMPDIR: temp, HYDRA_HOME: originalHome,
    HYDRA_TELEMETRY_DISABLED: '1', PATH: path + ':' + process.env.PATH,
    NODE_OPTIONS: '--hydra-fixture-invalid-option',
    DISPLAY: ':97', WAYLAND_DISPLAY: 'wayland-0', SSH_CONNECTION: '', SSH_TTY: '',
  }
  const run = (isolated = true, explicitEntry) => {
    const instance = randomUUID().replaceAll('-', '')
    const bridgeToken = explicitEntry === undefined ? undefined : randomUUID().replaceAll('-', '').repeat(2)
    const child = spawn('/bin/sh', [
      '-c', start, 'hydra-desktop', [prelude, ...(isolated ? [smoke] : []), bootstrap].join('\n'),
      ...(explicitEntry === undefined ? [] : ['--hydra-cli-entry', explicitEntry]), instance,
      ...(bridgeToken === undefined ? [] : ['--hydra-browser-pipe', bridgeToken]),
      ...(isolated ? [profile, workspaceName] : []),
    ], { cwd: root, env, stdio: ['pipe', 'pipe', 'pipe'], signal })
    return { child, instance, bridgeToken }
  }

  const legacy = join(root, 'legacy-bin.js')
  await writeFile(legacy, 'throw new Error("Legacy CLI was invoked")\n', { mode: 0o700 })
  await symlink(legacy, binary)
  const { child: rejected } = run()
  rejected.stdin.end()
  const rejectedError = readFileFromStream(rejected.stderr)
  assert.deepEqual(await once(rejected, 'close'), [1, null])
  assert.match(await rejectedError, /Install the Rust Desktop-compatible Hydra CLI/u)
  await assert.rejects(access(persistent), { code: 'ENOENT' })
  await rm(binary)
  await symlink(entry, binary)

  const checkedInstance = randomUUID().replaceAll('-', '')
  const checked = spawn('/bin/sh', [
    '-c', start, 'hydra-desktop', prelude + '\n' + preflight, checkedInstance,
  ], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'], signal })
  const checkedOutput = readFileFromStream(checked.stdout)
  const checkedErrors = readFileFromStream(checked.stderr)
  assert.deepEqual(await once(checked, 'close'), [0, null], await checkedErrors)
  assert.equal((await checkedOutput).trim(), checkedInstance)
  await assert.rejects(access(persistent), { code: 'ENOENT' })

  const token = randomUUID().replaceAll('-', '').repeat(2)
  const pipe = spawn('/bin/sh', [
    '-c', start, 'hydra-desktop',
    prelude + '\nconsole.log(JSON.stringify({ mode: process.env.HYDRA_DESKTOP_BROWSER_BRIDGE,'
      + ' authenticated: process.env.HYDRA_DESKTOP_BRIDGE_TOKEN.length === 64, arguments: process.argv.slice(2) }));',
    checkedInstance, '--hydra-browser-pipe', token,
  ], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'], signal })
  const pipeOutput = readFileFromStream(pipe.stdout)
  const pipeErrors = readFileFromStream(pipe.stderr)
  assert.deepEqual(await once(pipe, 'close'), [0, null], await pipeErrors)
  assert.deepEqual(JSON.parse(await pipeOutput), {
    mode: 'stdio', authenticated: true, arguments: ['web', '--no-open', '--host', '127.0.0.1', '--port', '0'],
  })

  await mkdir(profile)
  const sentinel = join(profile, 'existing.txt')
  await writeFile(sentinel, 'existing')
  const { child: collision } = run()
  collision.stdin.end()
  const collisionError = readFileFromStream(collision.stderr)
  assert.deepEqual(await once(collision, 'close'), [1, null])
  assert.match(await collisionError, /EEXIST/u)
  assert.equal(await readFile(sentinel, 'utf8'), 'existing')
  await rm(profile, { recursive: true })

  await rm(binary)
  await symlink(legacy, binary)
  await withHost(run(true, entry), async address => {
    await access(join(profile, 'profiles', 'web'))
    await assert.rejects(access(persistent), { code: 'ENOENT' })
    await assert.rejects(access(originalHome), { code: 'ENOENT' })
    const response = await fetch(address, { signal, redirect: 'error' })
    assert.equal(response.status, 200)
    assert.match(await response.text(), /<title>Hydra harness<\/title>/iu)
    const list = await rpc(address, 'host.listDirectory', { path: workspace })
    assert.equal(list.path, workspace)
    assert.equal(list.home, home)
    assert.equal(await readFile(join(workspace, 'sample.txt'), 'utf8'), 'Hydra WSL workspace\n')
    await register(address, workspace)
  })
  await assert.rejects(access(profile), { code: 'ENOENT' })
  await rm(binary)
  await symlink(entry, binary)

  const savedWorkspace = join(home, workspaceName)
  const existing = join(persistent, 'existing-profile-data.txt')
  await Promise.all([mkdir(persistent, { recursive: true }), mkdir(savedWorkspace)])
  const subfolder = join(savedWorkspace, 'Project # tiếng Việt')
  await mkdir(subfolder)
  await symlink(home, join(savedWorkspace, 'escape'), 'dir')
  const tty = cwd => spawn('/bin/sh', ['-c', terminal, 'hydra-terminal', savedWorkspace, cwd], {
    env: { ...env, SHELL: '/bin/sh', ENV: '' }, stdio: ['pipe', 'pipe', 'pipe'], signal,
  })
  const shell = tty(subfolder)
  shell.stdin.end('pwd -P\nexit 0\n')
  const terminalOutput = readFileFromStream(shell.stdout)
  assert.deepEqual(await once(shell, 'close'), [0, null])
  assert.equal((await terminalOutput).trim(), subfolder)
  const denied = tty(join(savedWorkspace, 'escape'))
  denied.stdin.end()
  const terminalErrors = readFileFromStream(denied.stderr)
  assert.deepEqual(await once(denied, 'close'), [1, null])
  assert.match(await terminalErrors, /outside its WSL workspace/u)
  await writeFile(existing, 'prior profile')
  const workspaceId = await withHost(run(false), address => register(address, savedWorkspace))
  await withHost(run(false), async address => {
    const host = await rpc(address, 'host.describe', {})
    assert.equal(host.home, home)
    const snapshot = await rpc(address, 'workspace.list', {})
    assert.equal(snapshot.items.find(item => item.workspaceId === workspaceId)?.path, savedWorkspace)
  })
  assert.equal(await readFile(existing, 'utf8'), 'prior profile')
  await assert.rejects(access(originalHome), { code: 'ENOENT' })
  console.log('WSL preflight, explicit CLI entry, authenticated Browser pipe, Host, workspace and terminal checks passed')
} finally {
  await rm(root, { recursive: true, force: true })
}

async function register(address, path) {
  const registered = await rpc(address, 'workspace.create', { path })
  assert.equal(registered.created, true)
  assert.equal(registered.workspace.path, path)
  const id = registered.workspace.workspaceId
  const snapshot = await rpc(address, 'workspace.list', {})
  assert.equal(snapshot.items.find(item => item.workspaceId === id)?.path, path)
  return id
}

async function withHost({ child, instance, bridgeToken }, verify) {
  const errors = readFileFromStream(child.stderr)
  const exit = once(child, 'close')
  try {
    const stdout = createInterface({ input: child.stdout })
    const prefix = 'HYDRA_DESKTOP_BRIDGE:'
    let address
    let pong = bridgeToken === undefined
    if (bridgeToken !== undefined) {
      const ping = (token, candidate) => JSON.stringify({ token, message: { type: 'hydra-wsl-smoke-ping', instance: candidate } }) + '\n'
      child.stdin.write(ping('f'.repeat(64), instance) + ping(bridgeToken, 'wrong-instance') + ping(bridgeToken, instance))
    }
    for await (const line of stdout) {
      const match = /^hydra web: (http:\/\/127\.0\.0\.1:\d+)$/u.exec(line)
      if (match) address = match[1]
      if (line.startsWith(prefix)) {
        assert.deepEqual(JSON.parse(line.slice(prefix.length)), {
          token: bridgeToken,
          message: { type: 'hydra-wsl-smoke-pong', instance },
        })
        pong = true
      }
      if (address && pong) break
    }
    if (!address || !pong) {
      child.stdin.destroy()
      await exit
      assert.fail('The Host did not announce readiness and the expected Browser response: ' + await errors)
    }
    const proof = await fetch(address + proofPath, { signal, redirect: 'error' })
    assert.equal(proof.status, 204)
    assert.equal(proof.headers.get('x-hydra-desktop-instance'), instance)
    assert.equal(proof.headers.get('cache-control'), 'no-store')
    const post = await fetch(address + proofPath, { method: 'POST', signal })
    assert.equal(post.status, 404)
    assert.equal(post.headers.get('x-hydra-desktop-instance'), null)
    const result = await verify(address)
    child.stdin.end()
    const status = await exit
    assert.deepEqual(status, [0, null], await errors)
    await assert.rejects(fetch(address, { signal }))
    return result
  } finally {
    child.stdin.destroy()
    if (child.exitCode === null) child.kill()
    await exit
  }
}

async function rpc(address, method, payload) {
  const response = await fetch(address + '/api/' + method, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ type: 'client-request', rpcId: method, method, payload }),
    redirect: 'error',
    signal,
  })
  assert.equal(response.status, 200)
  const reply = await response.json()
  assert.equal(reply.rpcId, method)
  assert.equal(reply.result.ok, true, JSON.stringify(reply.result))
  return reply.result.value
}

async function readFileFromStream(stream) {
  const chunks = []
  for await (const chunk of stream) chunks.push(chunk)
  return Buffer.concat(chunks).toString()
}
