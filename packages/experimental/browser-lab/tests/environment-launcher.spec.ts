/** Clean-shutdown environment switching and owned-pipe authentication. */
import { createRequire } from 'node:module'
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { spawn } from 'node:child_process'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { EventEmitter, once } from 'node:events'
import { PassThrough } from 'node:stream'
import { runInNewContext } from 'node:vm'
import { afterEach, describe, expect, it, vi } from 'vitest'

interface Selection { value: string; home?: string }
interface Launcher {
  initialize(): Promise<Selection>
  status(): Promise<{ choices: { value: string; ready: boolean }[] }>
  select(value: string): Promise<unknown>
  active(): Selection
  cleanShutdown(): Promise<void>
  nativePath(path: string): Promise<string>
  hostPath(path: string): Promise<string>
}
const { createEnvironmentLauncher, launchWslHost } = createRequire(import.meta.url)('../cef-shell/environment-launcher.cjs') as {
  createEnvironmentLauncher: (options: object) => Launcher
  launchWslHost: (selection: object, spawn: (command: string, args: readonly string[], options: object) => EventEmitter,
    onLine: (line: string) => void, options?: {
      patch?: string
      browserBackend?: 'cef' | 'electron'
      browserLab?: { rows: unknown[]; source: string }
      cefLabWslScope?: object
    }) => EventEmitter & { cleanupBrowserLab(): Promise<void> }
}
const roots: string[] = []
afterEach(async () => { for (const root of roots.splice(0)) await rm(root, { recursive: true, force: true }) })

async function bench() {
  const root = await mkdtemp(join(tmpdir(), 'hydra-environment-'))
  roots.push(root)
  const run = vi.fn(async (_command: string, args: string[]) => args[0] === '--list' ? 'Ubuntu\nBroken\n'
    : args[1] === 'Broken' ? 'HYDRA_PREFLIGHT:{"nodeVersion":"20.0.0","bridgeVersion":1}\n'
      : args[3] === 'wslpath' ? args[5] === '-u' ? '/mnt/c/work\n'
        : args[6] === '/mnt/c/work' ? 'C:\\work\n' : '\\\\wsl.localhost\\Ubuntu\\home\\user\\project\n'
        : `HYDRA_PREFLIGHT:${JSON.stringify({ nodeVersion: '22.19.0', bridgeVersion: 1, node: '/usr/bin/node', entry: '/opt/hydra/bin.js', home: '/home/user/.hydra/desktop-host' })}\n`)
  const options = { storePath: join(root, 'environment.json'), platform: 'win32', run }
  return { options, run, launcher: createEnvironmentLauncher(options) }
}

describe('Desktop environment launcher', () => {
  const scope = { distro: 'Ubuntu', home: "/tmp/CEF thử 'quoted';literal/identity", tmpdir: '/tmp/CEF thử/tmp' }

  it('uses one explicit Linux environment for the CEF probe, Host and path translation', async () => {
    const b = await bench()
    const run = vi.fn(async (_command: string, args: string[]) => args.includes('wslpath') ? 'C:\\work\n'
      : `HYDRA_PREFLIGHT:${JSON.stringify({ nodeVersion: '24.0.0', bridgeVersion: 1, node: '/usr/bin/node',
        entry: '/tmp/consumer/bin.js', home: `${scope.home}/.hydra/desktop-host` })}\n`)
    await writeFile(b.options.storePath, JSON.stringify({ clean: true, active: { value: 'native' },
      requested: { value: 'wsl:Ubuntu', node: '/usr/bin/node', entry: '/tmp/consumer/bin.js', home: '/tmp/host' } }))
    const launcher = createEnvironmentLauncher({ ...b.options, run, cefLabWslScope: scope })
    expect((await launcher.initialize()).home).toBe(`${scope.home}/.hydra/desktop-host`)
    expect(await launcher.nativePath('/mnt/c/work')).toBe('C:\\work')
    expect(await launcher.hostPath('C:\\work')).toBe('C:\\work')
    const prefix = ['--distribution', 'Ubuntu', '--exec', '/usr/bin/env', `HOME=${scope.home}`, `TMPDIR=${scope.tmpdir}`]
    for (const [command, args] of run.mock.calls) {
      expect(command).toBe('wsl.exe')
      expect(args.slice(0, prefix.length)).toEqual(prefix)
    }
    expect(run.mock.calls[0]?.[1].slice(prefix.length, prefix.length + 2)).toEqual(['sh', '-c'])
    const child = Object.assign(new EventEmitter(), { stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough() })
    const spawn = vi.fn((_command: string, _args: readonly string[], _options: object) => child)
    launchWslHost({ distro: 'Ubuntu', node: '/usr/bin/node', entry: '/tmp/consumer/bin.js', home: '/tmp/host' }, spawn, vi.fn(),
      { browserBackend: 'cef', cefLabWslScope: scope })
    expect(spawn.mock.calls[0]?.[1].slice(0, prefix.length + 2)).toEqual([...prefix, '/usr/bin/node', '--expose-internals'])
    expect(spawn.mock.calls[0]?.[2]).toEqual({ windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
    child.stdout.end()
    child.stdin.end()
  })

  it.each([null, [], {}, { ...scope, PATH: '/unexpected' }, { ...scope, distro: 'Ubuntu\nother' },
    { ...scope, home: '/' }, { ...scope, home: 'relative' }, { ...scope, home: '/tmp/../personal' },
    { ...scope, tmpdir: '/tmp/x\0other' }, { ...scope, tmpdir: '/tmp/line\nother' }, { ...scope, tmpdir: 1 }])(
    'rejects an invalid CEF Linux scope before any command: %j', async (cefLabWslScope) => {
      const b = await bench()
      expect(() => createEnvironmentLauncher({ ...b.options, cefLabWslScope })).toThrow('CEF lab WSL')
      expect(b.run).not.toHaveBeenCalled()
    },
  )

  it('refuses cross-distro and Electron launches before spawning', async () => {
    const b = await bench()
    const launcher = createEnvironmentLauncher({ ...b.options, cefLabWslScope: scope })
    await launcher.initialize()
    await expect(launcher.select('wsl:Other')).rejects.toThrow('another distro')
    expect(b.run).not.toHaveBeenCalled()
    const spawn = vi.fn()
    expect(() => launchWslHost({ distro: 'Other' }, spawn, vi.fn(), { browserBackend: 'cef', cefLabWslScope: scope })).toThrow('another distro')
    expect(() => launchWslHost({ distro: 'Ubuntu' }, spawn, vi.fn(), { browserBackend: 'electron', cefLabWslScope: scope })).toThrow('CEF lab backend')
    expect(spawn).not.toHaveBeenCalled()
  })

  it('threads the configured scope through native environment initialization and Host startup', async () => {
    const adapter = { initialize: vi.fn(async () => ({ value: 'wsl:Ubuntu', distro: 'Ubuntu', home: '/tmp/host' })) }
    const create = vi.fn(() => adapter)
    const child = Object.assign(new EventEmitter(), { stderr: new PassThrough(), postMessage: vi.fn() })
    child.postMessage.mockImplementation(() => { queueMicrotask(() => child.emit('close', 0)) })
    const launch = vi.fn((_selection: object, _spawn: unknown, _log: unknown, _options: object) => child)
    const local = createRequire(new URL('../cef-shell/native-environment.cjs', import.meta.url))
    const exported: { exports: { createNativeEnvironment?: (post: () => void, options: object) => Promise<{
      startRemote(options: object): void
      shutdown(clean: boolean): Promise<void>
    }> } } = { exports: {} }
    runInNewContext(await readFile(new URL('../cef-shell/native-environment.cjs', import.meta.url), 'utf8'), {
      module: exported, Promise, process: { env: { HYDRA_HOME: '/fixture' }, stdout: { write: vi.fn() }, stderr: new PassThrough() },
      require: (name: string): unknown => name === './environment-launcher.cjs'
        ? { createEnvironmentLauncher: create, launchWslHost: launch } : local(name),
    })
    const environment = await exported.exports.createNativeEnvironment!(vi.fn(), { cefLabWslScope: scope })
    expect(create).toHaveBeenCalledWith(expect.objectContaining({ cefLabWslScope: scope }))
    environment.startRemote({ browserBackend: 'cef' })
    expect(launch.mock.calls[0]?.[3]).toEqual(expect.objectContaining({ cefLabWslScope: scope, browserBackend: 'cef' }))
    await environment.shutdown(false)
    child.stderr.end()
  })

  it.each([
    { worker: undefined, scope: '{}', message: 'The WSL scope requires a CEF lab worker' },
    { worker: 'relative-worker.exe', scope: '{}', message: 'absolute Windows x64 worker path' },
  ])('refuses lab scope misconfiguration before loading a Host: $message', async ({ worker, scope, message }) => {
    const local = createRequire(new URL('../cef-shell/native-host.cjs', import.meta.url))
    const imports = vi.fn(() => { throw new Error('The Host must not be loaded') })
    const stopped = Promise.withResolvers<number>()
    const errors: string[] = []
    runInNewContext(await readFile(new URL('../cef-shell/native-host.cjs', import.meta.url), 'utf8'), {
      require: (name: string): unknown => name === 'node:module' ? { createRequire: imports }
        : name.startsWith('.') ? {} : local(name),
      process: { argv: ['node', 'native-host.cjs', '/fixture/bin.js'], platform: 'win32', arch: 'x64',
        env: { HYDRA_DESKTOP_CEF_LAB_WORKER: worker, HYDRA_DESKTOP_CEF_LAB_WSL_SCOPE: scope },
        stderr: { write: (line: string) => errors.push(line) }, exit: stopped.resolve },
    })
    expect(await stopped.promise).toBe(1)
    expect(errors.join('')).toContain(message)
    expect(imports).not.toHaveBeenCalled()
  })

  it('checks runtimes and applies a pending choice only following clean shutdown', async () => {
    const b = await bench()
    expect(await b.launcher.initialize()).toEqual({ value: 'native' })
    expect((await b.launcher.status()).choices).toMatchObject([{ ready: true }, { value: 'wsl:Ubuntu', ready: true }, { value: 'wsl:Broken', ready: false }])
    await expect(b.launcher.select('wsl:Broken')).rejects.toThrow('Node')
    await b.launcher.select('wsl:Ubuntu')
    expect(b.launcher.active().value).toBe('native')
    const unclean = createEnvironmentLauncher(b.options)
    expect((await unclean.initialize()).value).toBe('native')
    await unclean.cleanShutdown()
    const restarted = createEnvironmentLauncher(b.options)
    expect((await restarted.initialize()).value).toBe('wsl:Ubuntu')
    expect(await restarted.nativePath('/home/user/project')).toBe('\\\\wsl.localhost\\Ubuntu\\home\\user\\project')
    expect(await restarted.nativePath('/mnt/c/work')).toBe('C:\\work')
    expect(await restarted.hostPath('\\\\wsl.localhost\\Ubuntu\\home\\user\\project')).toBe('/home/user/project')
    const saved = JSON.parse(await readFile(b.options.storePath, 'utf8')) as { active: Selection }
    expect(saved.active.home).toBe('/home/user/.hydra/desktop-host')
    await expect(restarted.nativePath('/home/../etc')).rejects.toThrow('Invalid')
    await expect(restarted.select('wsl:Ubuntu\nmalicious')).rejects.toThrow('Invalid')
  })

  it('accepts bridge frames only from the owned child with its launch token', async () => {
    const child = Object.assign(new EventEmitter(), { stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough() })
    let handshake = ''
    child.stdin.on('data', (data) => { handshake += String(data) })
    const spawn = vi.fn((_command: string, _args: readonly string[], _options: object) => child)
    const log = vi.fn()
    const port = launchWslHost({ distro: 'Ubuntu', node: '/usr/bin/node', entry: '/opt/bin.js', home: '/home/user/.hydra' }, spawn, log)
    const message = vi.fn()
    port.on('message', message)
    const launch = JSON.parse(handshake) as { token: string; browserBackend: string }
    expect(launch.browserBackend).toBe('cef')
    child.stdout.write('Host ready\n')
    child.stdout.write(`HYDRA_DESKTOP_BRIDGE:${JSON.stringify({ token: 'wrong', message: { type: 'privileged' } })}\n`)
    child.stdout.write(`HYDRA_DESKTOP_BRIDGE:${JSON.stringify({ token: launch.token, message: { type: 'ready' } })}\n`)
    expect(message).toHaveBeenCalledExactlyOnceWith({ type: 'ready' })
    expect(log).toHaveBeenCalledExactlyOnceWith('Host ready')
    expect(spawn.mock.calls[0]?.[1].slice(0, 6)).toEqual(['--distribution', 'Ubuntu', '--exec', '/usr/bin/node', '--expose-internals', '-e'])
    expect(spawn.mock.calls[0]?.[2]).toMatchObject({ windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] })
    child.stdout.end()
    child.stdin.end()
  })

  it.each([
    { patch: '/tmp/hydra lab/cef.patch.yml', exitCode: 0 },
    { patch: '/tmp/hydra lab/../outside.yml', exitCode: 1 },
  ])('starts the Web bootstrap with $patch only when it is a normalized Linux path', async ({ patch, exitCode }) => {
    const root = await mkdtemp(join(tmpdir(), 'hydra-environment-'))
    roots.push(root)
    const fixture = join(root, 'inspect-argv.mjs')
    await writeFile(fixture, 'console.log(JSON.stringify({ args: process.argv.slice(2), browserBackend: process.env.HYDRA_DESKTOP_BROWSER_BACKEND }))\nprocess.stdin.destroy()\n')
    const entry = process.platform === 'win32' ? fixture.slice(2).replaceAll('\\', '/') : fixture
    const lines: string[] = []
    const port = launchWslHost({ distro: 'Ubuntu', node: '/usr/bin/node', entry, home: '/tmp/hydra' },
      (_command, args) => spawn(process.execPath, args.slice(-3), { cwd: root, windowsHide: true, stdio: 'pipe' }),
      line => lines.push(line), { patch, browserBackend: 'cef', browserLab: { rows: [], source: '' } })
    expect(await once(port, 'close')).toEqual([exitCode, null])
    expect(lines).toEqual(exitCode === 0
      ? [JSON.stringify({ args: ['web', '--patch', patch, '--no-open', '--host', '127.0.0.1', '--port', '0'], browserBackend: 'cef' })] : [])
  })

  it.each([false, true])('removes the staged CEF plugin after Host exit (interrupted: %s)', async (interrupted) => {
    const root = await mkdtemp(join(tmpdir(), 'hydra-environment-'))
    roots.push(root)
    const cli = join(root, 'consumer')
    const peer = join(cli, 'node_modules', '@hydraharness', 'test-peer')
    const home = join(root, 'profile')
    const sibling = '.cef-bootstrap-other-launch'
    const fixture = join(cli, 'web.mjs')
    await mkdir(peer, { recursive: true })
    await mkdir(join(home, sibling), { recursive: true })
    await writeFile(join(peer, 'package.json'), '{"type":"module","exports":"./index.js"}')
    await writeFile(join(peer, 'index.js'), 'export const peer = "installed CLI peer";\n')
    await writeFile(fixture, `import { writeSync } from 'node:fs'
import { readFile, writeFile } from 'node:fs/promises'
const rows = JSON.parse(await readFile(process.argv[process.argv.indexOf('--patch') + 1], 'utf8'))
const entry = rows[0].insert[0]
const { peer } = await import(entry.name)
await writeFile(entry.config.database, 'memory')
writeSync(1, JSON.stringify({ config: entry.config, peer, browser: rows[1].config }) + '\\n')
${interrupted ? "process.kill(process.pid, 'SIGKILL')" : ''}
process.stdin.destroy()
`)
    const posixPath = (path: string) => process.platform === 'win32' ? path.slice(2).replaceAll('\\', '/') : path
    const browser = { readinessTimeoutMs: 321 }
    const config = { database: 'C:/unused/browser-memory.sqlite', observationMode: 'full', memory: false, model: 'fixture:model' }
    const lines: string[] = []
    const port = launchWslHost({ distro: 'Ubuntu', node: '/usr/bin/node', entry: posixPath(fixture), home: posixPath(home) },
      (_command, args) => spawn(process.execPath, args.slice(-3), { cwd: root, windowsHide: true, stdio: 'pipe' }),
      line => lines.push(line), { browserBackend: 'cef', browserLab: {
        rows: [{ insert: [{ id: 'browser-lab', name: 'file:///C:/unused/browser-lab.mjs', config }] },
          { id: 'browser-runtime', config: browser }],
        source: 'export { peer } from "@hydraharness/test-peer";\n',
      } })
    const [code, signal] = await once(port, 'close') as [number | null, NodeJS.Signals | null]
    expect(code !== 0 || signal !== null).toBe(interrupted)
    if (interrupted) {
      expect(await readdir(home)).toHaveLength(3)
      await port.cleanupBrowserLab()
      await port.cleanupBrowserLab()
    }
    expect(lines.map(line => JSON.parse(line) as unknown)).toEqual([{
      config: { ...config, database: join(posixPath(home), 'browser-memory.sqlite') },
      peer: 'installed CLI peer',
      browser,
    }])
    expect((await readdir(home)).sort()).toEqual([sibling, 'browser-memory.sqlite'])
  })
})
