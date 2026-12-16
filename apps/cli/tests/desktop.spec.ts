import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { constants } from 'node:os'
import { delimiter, dirname, join, resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { desktopExecutable, runDesktop } from '../src/desktop.ts'

vi.mock('node:child_process', () => ({ spawnSync: vi.fn() }))
vi.mock('node:fs', () => ({ existsSync: vi.fn() }))

const result = { pid: 1, output: [], stdout: '', stderr: '', status: 0, signal: null }
const cli = resolve('checkout/apps/cli/lib/bin.js')
const name = process.platform === 'win32' ? 'hydra-desktop.exe' : 'hydra-desktop'
const hostName = process.platform === 'win32' ? 'hydra-harness.exe' : 'hydra-harness'

beforeEach(() => {
  vi.stubEnv('HYDRA_DESKTOP_BIN', undefined)
  vi.stubEnv('PATH', '')
})
afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllEnvs()
  vi.mocked(spawnSync).mockReset()
  vi.mocked(existsSync).mockReset()
})

describe('desktopExecutable', () => {
  it.each([
    join('checkout/apps/cli/lib/desktop', name),
    join('checkout/apps/desktop/target/release', name),
    join('checkout/apps/desktop/target/debug', name),
  ])('finds the native binary at %s', (path) => {
    vi.mocked(existsSync).mockImplementation(candidate =>
      candidate === resolve(path) || candidate === resolve(dirname(path), hostName))
    expect(desktopExecutable(cli)).toBe(resolve(path))
  })

  it('finds a paired Desktop on PATH and skips the standalone preview', () => {
    const legacy = resolve('old-desktop')
    const current = resolve('native-installation')
    vi.stubEnv('PATH', [legacy, current].join(delimiter))
    const files = [join(legacy, name), join(current, name), join(current, hostName)]
    vi.mocked(existsSync).mockImplementation(candidate => files.includes(String(candidate)))
    expect(desktopExecutable(cli, '')).toBe(join(current, name))
  })

  it('reports a missing native pair without resolving an unpaired PATH command', () => {
    vi.stubEnv('PATH', resolve('old-desktop'))
    vi.mocked(existsSync).mockImplementation(candidate => candidate === resolve('old-desktop', name))
    expect(() => desktopExecutable(cli)).toThrow('No hydra-desktop and hydra-harness pair found')
  })
})

describe('runDesktop', () => {
  it('launches Desktop by default and preserves the Host entry and exit status', () => {
    vi.stubEnv('HYDRA_HOME', 'user-home')
    vi.mocked(existsSync).mockImplementation(file => !String(file).endsWith('package.json'))
    vi.mocked(spawnSync).mockReturnValue({ ...result, status: 4 })
    expect(runDesktop(['--smoke'], cli)).toBe(4)
    expect(spawnSync).toHaveBeenCalledWith(resolve('checkout/apps/cli/lib/desktop', name), ['--smoke'], expect.anything())
    expect(vi.mocked(spawnSync).mock.lastCall?.[2]?.env).toMatchObject({
      HYDRA_DESKTOP_CLI_ENTRY: cli,
      HYDRA_DESKTOP_NODE: process.execPath,
      HYDRA_HOME: 'user-home',
    })
  })

  it('forwards the signal status for an absolute desktop binary override', () => {
    const native = resolve('custom-hydra-desktop')
    vi.stubEnv('HYDRA_DESKTOP_BIN', native)
    vi.mocked(spawnSync).mockReturnValue({ ...result, status: null, signal: 'SIGINT' })
    expect(runDesktop([], cli)).toBe(128 + constants.signals.SIGINT)
    expect(vi.mocked(spawnSync).mock.calls[0]?.[0]).toBe(native)

    vi.mocked(spawnSync).mockReturnValue({ ...result, status: null })
    expect(runDesktop([])).toBe(1)
  })

  it('reports invalid paths and missing Desktop without falling back', () => {
    const output = vi.spyOn(process.stderr, 'write').mockReturnValue(true)
    vi.stubEnv('HYDRA_DESKTOP_BIN', 'relative-binary')
    expect(runDesktop([], cli)).toBe(1)
    expect(spawnSync).not.toHaveBeenCalled()
    expect(output.mock.calls.flat().join('')).toContain('must be an absolute path')

    vi.stubEnv('HYDRA_DESKTOP_BIN', undefined)
    vi.mocked(existsSync).mockImplementation(file => !String(file).endsWith('package.json'))
    vi.mocked(spawnSync).mockReturnValue({ ...result, error: new Error('spawn ENOENT') })
    expect(runDesktop([], cli)).toBe(1)
    expect(output.mock.calls.flat().join('')).toContain('could not start Desktop: spawn ENOENT')
    expect(vi.mocked(spawnSync).mock.calls).toHaveLength(1)
  })
})
