/** Clean-shutdown environment switching and owned-pipe authentication. */
import { createRequire } from 'node:module'
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { spawn } from 'node:child_process'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { EventEmitter, once } from 'node:events'
import { PassThrough } from 'node:stream'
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
const { createEnvironmentLauncher, launchWslHost } = createRequire(import.meta.url)('../environment-launcher.cjs') as {
  createEnvironmentLauncher: (options: object) => Launcher
  launchWslHost: (selection: object, spawn: (command: string, args: readonly string[], options: object) => EventEmitter,
    onLine: (line: string) => void, options?: {
      patch?: string
      browserBackend?: 'cef' | 'electron'
      browserLab?: { rows: unknown[]; source: string }
    }) => EventEmitter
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
    expect(launch.browserBackend).toBe('electron')
    child.stdout.write('Host ready\n')
    child.stdout.write(`HYDRA_DESKTOP_BRIDGE:${JSON.stringify({ token: 'wrong', message: { type: 'privileged' } })}\n`)
    child.stdout.write(`HYDRA_DESKTOP_BRIDGE:${JSON.stringify({ token: launch.token, message: { type: 'ready' } })}\n`)
    expect(message).toHaveBeenCalledExactlyOnceWith({ type: 'ready' })
    expect(log).toHaveBeenCalledExactlyOnceWith('Host ready')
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

  it('loads the staged CEF plugin with the installed CLI peers and retains only profile data', async () => {
    const root = await mkdtemp(join(tmpdir(), 'hydra-environment-'))
    roots.push(root)
    const cli = join(root, 'consumer')
    const peer = join(cli, 'node_modules', '@hydraharness', 'test-peer')
    const home = join(root, 'profile')
    const fixture = join(cli, 'web.mjs')
    await mkdir(peer, { recursive: true })
    await writeFile(join(peer, 'package.json'), '{"type":"module","exports":"./index.js"}')
    await writeFile(join(peer, 'index.js'), 'export const peer = "installed CLI peer";\n')
    await writeFile(fixture, `import { readFile, writeFile } from 'node:fs/promises'
const rows = JSON.parse(await readFile(process.argv[process.argv.indexOf('--patch') + 1], 'utf8'))
const entry = rows[0].insert[0]
const { peer } = await import(entry.name)
await writeFile(entry.config.database, 'memory')
console.log(JSON.stringify({ config: entry.config, peer, browser: rows[1].config }))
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
          { id: 'browser-electron', config: browser }],
        source: 'export { peer } from "@hydraharness/test-peer";\n',
      } })
    expect(await once(port, 'close')).toEqual([0, null])
    expect(lines.map(line => JSON.parse(line) as unknown)).toEqual([{
      config: { ...config, database: join(posixPath(home), 'browser-memory.sqlite') },
      peer: 'installed CLI peer',
      browser,
    }])
    expect(await readdir(home)).toEqual(['browser-memory.sqlite'])
  })
})
