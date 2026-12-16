/** Exercise Node resolution in both global and hoisted npm installations. */

import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { desktopExecutable } from '../src/desktop.ts'

const suffix = process.platform === 'win32' ? '.exe' : ''
const desktop = 'hydra-desktop' + suffix
const host = 'hydra-harness' + suffix
const name = `@hydraharness/harness-desktop-${process.platform}-${process.arch}`
const version = '1.0.0-rc.1'
let root: string
let cli: string
let entry: string

beforeEach(() => {
  root = realpathSync(mkdtempSync(join(tmpdir(), 'Hydra npm # ')))
  cli = join(root, 'node_modules/@hydraharness/harness')
  entry = join(cli, 'lib/bin.js')
  mkdirSync(join(cli, 'lib'), { recursive: true })
  writeFileSync(join(cli, 'package.json'), JSON.stringify({ version, optionalDependencies: { [name]: version } }))
  vi.stubEnv('PATH', root)
  for (const file of [desktop, host]) writeFileSync(join(root, file), '')
})

afterEach(() => {
  vi.unstubAllEnvs()
  rmSync(root, { recursive: true, force: true })
})

function install(base: string): string {
  const pkg = join(base, 'node_modules', name)
  mkdirSync(join(pkg, 'web-dist'), { recursive: true })
  writeFileSync(join(pkg, 'package.json'), JSON.stringify({ name, version }))
  for (const file of [desktop, host, 'hydra-native.json', 'web-dist/index.html']) writeFileSync(join(pkg, file), '')
  return pkg
}

it.each(['nested', 'hoisted'])('prefers a %s npm installation over PATH and honors an explicit override', (layout) => {
  const pkg = install(layout === 'nested' ? cli : root)
  expect(desktopExecutable(entry)).toBe(join(pkg, desktop))
  expect(desktopExecutable(entry, join(root, desktop))).toBe(join(root, desktop))
})

it('retains the standalone installation when optional dependencies are omitted', () => {
  expect(desktopExecutable(entry)).toBe(join(root, desktop))
  vi.stubEnv('PATH', '')
  expect(() => desktopExecutable(entry)).toThrow('npm install -g @hydraharness/harness --include=optional')
})

it('skips unrelated packages when the source CLI has no npm Desktop dependency', () => {
  install(root)
  writeFileSync(join(cli, 'package.json'), JSON.stringify({ version }))
  expect(desktopExecutable(entry)).toBe(join(root, desktop))
})

it.each([desktop, host, 'hydra-native.json', 'web-dist/index.html'])('rejects a package missing %s even with a pair on PATH', (file) => {
  const pkg = install(cli)
  rmSync(join(pkg, file))
  expect(() => desktopExecutable(entry)).toThrow(`Expected a complete ${name}@${version}`)
})

it.each([{ name, version: '1.0.0' }, { name: 'another-app', version }])('rejects mismatched package metadata %j', (metadata) => {
  const pkg = install(root)
  writeFileSync(join(pkg, 'package.json'), JSON.stringify(metadata))
  expect(() => desktopExecutable(entry)).toThrow('Expected a complete')
})
