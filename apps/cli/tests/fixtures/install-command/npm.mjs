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
    const entry = join(modules, '@hydraharness/harness/lib/bin.js')
    mkdirSync(dirname(entry), { recursive: true })
    writeFileSync(entry, `console.log(${JSON.stringify(args[2].slice('@hydraharness/harness@'.length))})\n`)
    const shim = windows ? join(prefix, 'hydra.cmd') : join(prefix, 'bin/hydra')
    mkdirSync(dirname(shim), { recursive: true })
    writeFileSync(shim, '')
    if (process.env.HYDRA_INSTALL_TEST_DESKTOP === '1') {
      const desktop = join(modules, '@hydraharness/harness-desktop')
      mkdirSync(desktop, { recursive: true })
      writeFileSync(join(desktop, 'native-launcher.cjs'), `
const { spawnSync } = require('node:child_process')
const { mkdirSync, writeFileSync } = require('node:fs')
const { join } = require('node:path')
const target = join(__dirname, 'bin', 'hydra-desktop.exe')
const fixture = join(__dirname, 'main.cjs')
exports.installNativeDesktopShortcut = entry => {
  if (process.env.HYDRA_INSTALL_TEST_SHORTCUT_FAILURE === '1') throw new Error('Desktop is not writable')
  const folder = join(process.env.HYDRA_INSTALL_TEST_PREFIX, 'Desktop')
  const path = join(folder, 'Hydra Harness.lnk')
  mkdirSync(folder, { recursive: true })
  writeFileSync(path, JSON.stringify({ target, entry }))
  return path
}
exports.runNativeDesktop = args => spawnSync(process.execPath, [fixture, ...args], { stdio: 'inherit' })
`)
      writeFileSync(join(desktop, 'main.cjs'), 'console.log("Desktop opened")\n')
    }
  }
} else {
  throw new Error('unexpected npm invocation: ' + JSON.stringify(args))
}
