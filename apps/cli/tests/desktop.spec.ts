import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { constants } from 'node:os'
import { join, resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { desktopExecutable, runDesktop } from '../src/desktop.ts'

vi.mock('node:child_process', () => ({ spawnSync: vi.fn() }))
vi.mock('node:fs', () => ({ existsSync: vi.fn() }))

const result = { pid: 1, output: [], stdout: '', stderr: '', status: 0, signal: null }
const cli = resolve('checkout/apps/cli/lib/bin.js')
const name = process.platform === 'win32' ? 'hydra-desktop-rust.exe' : 'hydra-desktop-rust'

beforeEach(() => { vi.stubEnv('HYDRA_DESKTOP_RUST_BIN', undefined) })
afterEach(() => {
  vi.restoreAllMocks()
  vi.unstubAllEnvs()
  vi.mocked(spawnSync).mockReset()
  vi.mocked(existsSync).mockReset()
})

describe('desktopExecutable', () => {
  it.each([
    join('checkout/apps/cli/lib/desktop', name),
    join('checkout/apps/desktop-rust/target/release', name),
    join('checkout/apps/desktop-rust/target/debug', name),
  ])('finds the native binary at %s', (path) => {
    vi.mocked(existsSync).mockImplementation(candidate => candidate === resolve(path))
    expect(desktopExecutable(cli)).toBe(resolve(path))
  })

  it('uses PATH when no packaged or checkout binary is present', () => {
    expect(desktopExecutable(cli, '')).toBe(name)
  })
})

describe('runDesktop', () => {
  it('launches Rust by default and preserves the Host entry and exit status', () => {
    vi.stubEnv('HYDRA_HOME', 'user-home')
    vi.mocked(spawnSync).mockReturnValue({ ...result, status: 4 })
    expect(runDesktop(['--smoke'], cli)).toBe(4)
    expect(spawnSync).toHaveBeenCalledWith(name, ['--smoke'], expect.anything())
    expect(vi.mocked(spawnSync).mock.lastCall?.[2]?.env).toMatchObject({
      HYDRA_DESKTOP_CLI_ENTRY: cli,
      HYDRA_DESKTOP_NODE: process.execPath,
      HYDRA_HOME: 'user-home',
    })
  })

  it('forwards the signal status for an absolute Rust binary override', () => {
    const native = resolve('custom-hydra-desktop-rust')
    vi.stubEnv('HYDRA_DESKTOP_RUST_BIN', native)
    vi.mocked(spawnSync).mockReturnValue({ ...result, status: null, signal: 'SIGINT' })
    expect(runDesktop([], cli)).toBe(128 + constants.signals.SIGINT)
    expect(vi.mocked(spawnSync).mock.calls[0]?.[0]).toBe(native)

    vi.mocked(spawnSync).mockReturnValue({ ...result, status: null })
    expect(runDesktop([])).toBe(1)
  })

  it('reports invalid paths and missing Rust without falling back', () => {
    const output = vi.spyOn(process.stderr, 'write').mockReturnValue(true)
    vi.stubEnv('HYDRA_DESKTOP_RUST_BIN', 'relative-binary')
    expect(runDesktop([], cli)).toBe(1)
    expect(spawnSync).not.toHaveBeenCalled()
    expect(output.mock.calls.flat().join('')).toContain('must be an absolute path')

    vi.stubEnv('HYDRA_DESKTOP_RUST_BIN', undefined)
    vi.mocked(spawnSync).mockReturnValue({ ...result, error: new Error('spawn ENOENT') })
    expect(runDesktop([], cli)).toBe(1)
    expect(output.mock.calls.flat().join('')).toContain('could not start Rust Desktop: spawn ENOENT')
    expect(vi.mocked(spawnSync).mock.calls).toHaveLength(1)
  })
})
