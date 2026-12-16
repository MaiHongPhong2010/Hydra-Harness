/** Pack one runner's native installation and launch it from an offline npm consumer. */

import { copyFileSync, globSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, unlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { desktopExecutable } from '../../apps/cli/src/desktop.ts'
import { desktopManifests, desktopTarball } from './desktop.ts'
import { capture, isEntry, run } from './process.ts'

function main(): void {
  const [installation, destination, ...extra] = process.argv.slice(2)
  if (!installation || !destination || extra.length) throw new Error('usage: pack-desktop.ts <native installation> <output directory>')
  const { version } = JSON.parse(readFileSync('apps/cli/package.json', 'utf8')) as { version: string }
  const manifest = desktopManifests(version).find(pkg => pkg.os.includes(process.platform) && pkg.cpu.includes(process.arch))
  if (!manifest) throw new Error(`Unsupported Desktop build runner ${process.platform}-${process.arch}`)
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'hydra-npm-desktop-')))
  try {
    const stage = join(root, 'package')
    const suffix = process.platform === 'win32' ? '.exe' : ''
    run(process.execPath, ['apps/desktop/package-native.mjs',
      resolve(installation, 'hydra-desktop' + suffix), resolve(installation, 'hydra-harness' + suffix),
      resolve(installation, 'web-dist'), stage])
    for (const map of globSync('web-dist/**/*.map', { cwd: stage })) unlinkSync(join(stage, map))
    writeFileSync(join(stage, 'package.json'), JSON.stringify(manifest, null, 2) + '\n')
    capture('npm', ['pack', '--ignore-scripts', '--silent', '--pack-destination', '..'], { cwd: stage })
    const filename = desktopTarball(root, manifest)

    const cli = join(root, 'consumer')
    mkdirSync(cli)
    writeFileSync(join(cli, 'package.json'), JSON.stringify({
      name: '@hydraharness/harness', version, optionalDependencies: { [manifest.name]: version },
    }))
    capture('npm', ['install', '--offline', '--no-save', '--ignore-scripts', '--include=optional',
      '--no-audit', '--no-fund', '../' + filename], { cwd: cli })
    const bin = desktopExecutable(join(cli, 'lib/bin.js'))
    if (bin !== join(cli, 'node_modules', manifest.name, 'hydra-desktop' + suffix)) {
      throw new Error('Desktop was resolved outside the installed npm package')
    }
    const stdout = capture(bin, ['--smoke'], {
      cwd: cli, env: { ...process.env, HYDRA_HOME: join(root, 'profile'), HYDRA_TELEMETRY_DISABLED: '1' },
    })
    if (!stdout.includes('native Host HTTP 200 and clean shutdown')) throw new Error('npm Desktop smoke failed: ' + stdout)
    mkdirSync(destination, { recursive: true })
    copyFileSync(join(root, filename), join(destination, filename))
    console.log(`Verified ${filename} with npm and the native Host`)
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
}

if (isEntry(import.meta.url)) main()
