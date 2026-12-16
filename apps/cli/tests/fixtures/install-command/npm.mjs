/** Keyless npm process fixture; the release probe separately drives the real installer. */
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

const args = process.argv.slice(2)
const prefix = process.env.HYDRA_INSTALL_TEST_PREFIX
appendFileSync(join(prefix, 'npm-calls'), JSON.stringify(args) + '\n')
if (args[0] === 'prefix') {
  console.log(prefix)
} else if (args[0] === 'install') {
  if (process.env.HYDRA_INSTALL_TEST_FAILURE === '1') {
    console.error('npm fixture: global prefix is not writable')
    process.exitCode = 1
  } else {
    const windows = process.platform === 'win32' || process.env.HYDRA_INSTALL_TEST_DESKTOP === '1'
    const modules = windows ? join(prefix, 'node_modules') : join(prefix, 'lib/node_modules')
    const cli = join(modules, '@hydraharness/harness')
    const entry = join(cli, 'lib/bin.js')
    const version = args[2].slice('@hydraharness/harness@'.length)
    mkdirSync(dirname(entry), { recursive: true })
    writeFileSync(entry, `console.log(${JSON.stringify(version)})\n`)
    if (process.env.HYDRA_INSTALL_TEST_DESKTOP === '1') {
      const name = `@hydraharness/harness-desktop-win32-${process.arch}`
      const desktop = join(cli, 'node_modules', name)
      mkdirSync(join(desktop, 'web-dist'), { recursive: true })
      writeFileSync(join(cli, 'package.json'), JSON.stringify({ version, optionalDependencies: { [name]: version } }))
      writeFileSync(join(desktop, 'package.json'), JSON.stringify({ name, version }))
      for (const file of ['hydra-desktop.exe', 'hydra-harness.exe', 'hydra-native.json', 'web-dist/index.html']) {
        writeFileSync(join(desktop, file), '')
      }
    }
    const shim = windows ? join(prefix, 'hydra.cmd') : join(prefix, 'bin/hydra')
    mkdirSync(dirname(shim), { recursive: true })
    writeFileSync(shim, '')
  }
} else {
  throw new Error('unexpected npm invocation: ' + JSON.stringify(args))
}
