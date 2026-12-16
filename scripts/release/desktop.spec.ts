/** Native npm release metadata and publication checks against real tar archives. */

import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { afterEach, expect, it } from 'vitest'
import { desktopManifests, desktopTarballs, verifyDesktopRelease } from './desktop.ts'
import { tarballName } from './families.ts'
import { capture } from './process.ts'

const cli = { name: '@hydraharness/harness', version: '0.1.1-rc.99' }
const platforms = desktopManifests(cli.version)
const roots: string[] = []

afterEach(() => {
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true })
})

function fixture(): string {
  const root = mkdtempSync(join(tmpdir(), 'hydra-npm-release-'))
  roots.push(root)
  return root
}

function archive(root: string, name: string, manifest: unknown, files: string[] = []): void {
  const stage = mkdtempSync(join(root, 'stage-'))
  mkdirSync(join(stage, 'package'))
  writeFileSync(join(stage, 'package/package.json'), JSON.stringify(manifest))
  for (const file of files) {
    const path = join(stage, 'package', file)
    mkdirSync(dirname(path), { recursive: true })
    writeFileSync(path, 'fixture')
  }
  capture('tar', ['-czf', join(root, name), '-C', stage, 'package'])
}

it('publishes one package per os and cpu pair, with Linux restricted to glibc', () => {
  expect(platforms).toHaveLength(6)
  for (const os of ['win32', 'linux', 'darwin']) {
    for (const cpu of ['x64', 'arm64']) {
      const pkg = platforms.find(item => item.name === `@hydraharness/harness-desktop-${os}-${cpu}`)
      expect(pkg).toMatchObject({ os: [os], cpu: [cpu], version: cli.version, publishConfig: { access: 'public' } })
      expect(pkg?.libc).toEqual(os === 'linux' ? ['glibc'] : undefined)
    }
  }
})

it('requires the native builds to precede the CLI and the CLI to request their exact versions', () => {
  const root = fixture()
  for (const pkg of platforms) {
    const suffix = pkg.os.includes('win32') ? '.exe' : ''
    archive(root, tarballName(pkg), pkg, ['hydra-desktop' + suffix, 'hydra-harness' + suffix, 'hydra-native.json',
      'web-dist/index.html', 'licenses/native-web-formatter.txt', 'licenses/native-image-codecs.txt', 'licenses/native-web-auth.txt'])
  }
  const order = [...platforms.map(tarballName), tarballName(cli)]
  const optionalDependencies = Object.fromEntries(platforms.map(pkg => [pkg.name, pkg.version]))
  archive(root, tarballName(cli), { ...cli, optionalDependencies })
  expect(() => { verifyDesktopRelease(root, cli, order) }).not.toThrow()
  expect(() => { verifyDesktopRelease(root, cli, order.toReversed()) }).toThrow('before the Hydra CLI')
  expect(() => { verifyDesktopRelease(root, cli, order.slice(1)) }).toThrow('before the Hydra CLI')
  archive(root, tarballName(cli), { ...cli, optionalDependencies: {} })
  expect(() => { verifyDesktopRelease(root, cli, order) }).toThrow('CLI must pin')
}, 30_000)

it('rejects a mislabeled build, missing payloads and source maps', () => {
  const root = fixture()
  const pkg = platforms[0]!
  const file = tarballName(pkg)
  archive(root, file, { ...pkg, cpu: ['arm64'] })
  expect(() => desktopTarballs(root, cli.version)).toThrow('Unexpected Desktop manifest')
  archive(root, file, pkg, ['hydra-desktop'])
  expect(() => desktopTarballs(root, cli.version)).toThrow('lacks hydra-harness')
  archive(root, file, pkg, ['web-dist/app.js.map'])
  expect(() => desktopTarballs(root, cli.version)).toThrow('publishes source map')
})
