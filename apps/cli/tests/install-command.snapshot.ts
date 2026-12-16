/** Assembled CLI transcript for persistent command setup on the first bare npx run. */

import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { execa } from 'execa'
import { afterEach, expect, it } from 'vitest'

const roots: string[] = []
const version = (JSON.parse(readFileSync(new URL('../package.json', import.meta.url), 'utf8')) as { version: string }).version
const source = fileURLToPath(new URL('../src/bin.ts', import.meta.url))
const built = fileURLToPath(new URL('../lib/bin.js', import.meta.url))
const hook = new URL('./fixtures/install-command/tty.mjs', import.meta.url).href
const npm = fileURLToPath(new URL('./fixtures/install-command/npm.mjs', import.meta.url))

afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true })
})

function fixture(): string {
  const root = mkdtempSync(join(tmpdir(), 'hydra-install-command-'))
  roots.push(root)
  return root
}

async function run(root: string, args: string[] = [], overrides: NodeJS.ProcessEnv = {}) {
  const directory = process.platform === 'win32' ? root : join(root, 'bin')
  const builtMode = process.env.HYDRA_EXAMPLE_MODE === 'lib'
  return execa(process.execPath, [
    ...builtMode ? [] : ['--import', 'tsx/esm'],
    '--import', hook, builtMode ? built : source, ...args,
  ], {
    input: 'q\n', reject: false, timeout: 20_000,
    env: {
      ...process.env, CI: '', NODE_OPTIONS: '', NODE_PATH: '',
      npm_command: 'exec', npm_lifecycle_event: 'npx', npm_execpath: npm,
      HYDRA_INSTALL_TEST_PREFIX: root, HYDRA_INSTALL_TEST_FAILURE: '', HYDRA_INSTALL_TEST_TTY: '1',
      PATH: `${directory}${delimiter}${process.env.PATH ?? process.env.Path ?? ''}`,
      ...overrides,
    },
    extendEnv: false,
  })
}

function calls(root: string): string[][] {
  const path = join(root, 'npm-calls')
  return existsSync(path) ? readFileSync(path, 'utf8').trim().split('\n').map(line => JSON.parse(line) as string[]) : []
}

it('installs the running release, then reuses it and opens the ordinary menu', async () => {
  const root = fixture()
  const first = await run(root)
  const second = await run(root)
  expect({
    firstCode: first.exitCode,
    firstOutput: first.stdout.replaceAll(version, '{{version}}'),
    secondCode: second.exitCode,
    secondOutput: second.stdout,
    stderr: first.stderr + second.stderr,
    calls: calls(root).map(args => args.map(arg => arg.replaceAll(version, '{{version}}'))),
  }).toMatchSnapshot()
})

it('reports a missing PATH entry without claiming the command is ready', async () => {
  const root = fixture()
  const result = await run(root, [], { PATH: process.env.PATH ?? process.env.Path ?? '' })
  const directory = process.platform === 'win32' ? root : join(root, 'bin')
  expect({ code: result.exitCode, output: result.stdout.replaceAll(version, '{{version}}').replaceAll(directory, '{{bin}}'), stderr: result.stderr }).toMatchSnapshot()
})

it('reports failed installation and does not open the menu', async () => {
  const root = fixture()
  const result = await run(root, [], { HYDRA_INSTALL_TEST_FAILURE: '1' })
  expect({ code: result.exitCode, output: result.stdout.replaceAll(version, '{{version}}'), stderr: result.stderr }).toMatchSnapshot()
})

it('prints Desktop command help without installing globally or opening a native window', async () => {
  const root = fixture()
  const result = await run(root, ['desktop', '--help'])
  expect({ code: result.exitCode, output: result.stdout, stderr: result.stderr, calls: calls(root) }).toMatchSnapshot()
})

it.each([
  { args: ['--version'], env: {} },
  { args: ['--help'], env: {} },
  { args: ['desktop', '--help'], env: {} },
  { args: [], env: { npm_command: '', npm_lifecycle_event: '' } },
  { args: [], env: { CI: '1' } },
  { args: [], env: { HYDRA_INSTALL_TEST_TTY: '0' } },
])('leaves npm untouched for $args and $env', async ({ args, env }) => {
  const root = fixture()
  const result = await run(root, args, env)
  expect(calls(root)).toEqual([])
  expect(result.stdout).not.toContain('Installing hydra')
})

it.each([
  { shortcut: false, fail: false, args: [['--install-shortcut'], []] },
  { shortcut: false, fail: true, args: [['--install-shortcut']] },
  { shortcut: true, fail: false, args: [['--install-shortcut']] },
])('uses the persistent Windows CLI for Desktop setup ($shortcut, $fail)', async ({ shortcut, fail, args }) => {
  const root = fixture()
  const binary = shortcut ? join(root, 'hydra-desktop.exe') : join(realpathSync(root),
    'node_modules/@hydraharness/harness/node_modules/@hydraharness', `harness-desktop-win32-${process.arch}`, 'hydra-desktop.exe')
  const options = {
    HYDRA_INSTALL_TEST_DESKTOP: '1', HYDRA_INSTALL_TEST_BINARY: binary, HYDRA_DESKTOP_BIN: shortcut ? binary : '',
    HYDRA_INSTALL_TEST_SHORTCUT_FAILURE: fail ? '1' : '',
    PATH: `${root}${delimiter}${process.env.PATH ?? process.env.Path ?? ''}`,
  }
  const command = shortcut ? ['desktop', '--install-shortcut'] : ['desktop']
  const first = await run(root, command, options)
  const second = await run(root, command, options)
  const desktopCalls = readFileSync(join(root, 'desktop-calls'), 'utf8').trim().split('\n').map(line => JSON.parse(line) as unknown)
  expect(desktopCalls).toEqual([...args, ...args].map(action => ({
    file: binary,
    args: action,
    cli: join(root, 'node_modules/@hydraharness/harness/lib/bin.js'),
    node: process.execPath,
  })))
  const normalize = (value: string) => value.replaceAll(version, '{{version}}').replaceAll(root, '{{prefix}}').replaceAll('\\', '/')
  expect({
    first: { code: first.exitCode, stdout: normalize(first.stdout), stderr: first.stderr },
    second: { code: second.exitCode, stdout: normalize(second.stdout), stderr: second.stderr },
    npm: calls(root).map(call => call.map(normalize)),
  }).toMatchSnapshot()
})
