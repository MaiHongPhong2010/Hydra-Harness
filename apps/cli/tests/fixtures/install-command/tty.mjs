/** Simulate terminal handles for the assembled launcher, with ordinary pipe input. */
import childProcess from 'node:child_process'
import { appendFileSync } from 'node:fs'
import { syncBuiltinESMExports } from 'node:module'
import { join } from 'node:path'

for (const stream of [process.stdin, process.stdout]) {
  Object.defineProperty(stream, 'isTTY', { value: process.env.HYDRA_INSTALL_TEST_TTY !== '0' })
}

if (process.env.HYDRA_INSTALL_TEST_DESKTOP === '1') {
  Object.defineProperty(process, 'platform', { value: 'win32' })
  const original = childProcess.spawnSync
  childProcess.spawnSync = (file, args, options) => {
    if (file !== process.env.HYDRA_DESKTOP_RUST_BIN) return original(file, args, options)
    appendFileSync(join(process.env.HYDRA_INSTALL_TEST_PREFIX, 'desktop-calls'), JSON.stringify({
      file, args, cli: options.env.HYDRA_DESKTOP_CLI_ENTRY, node: options.env.HYDRA_DESKTOP_NODE,
    }) + '\n')
    if (args[0] === '--install-shortcut' && process.env.HYDRA_INSTALL_TEST_SHORTCUT_FAILURE === '1') {
      process.stderr.write('Windows did not save the shortcut\n')
      return { status: 1, signal: null }
    }
    if (args[0] === '--install-shortcut') process.stdout.write('Rust Desktop shortcut saved\n')
    else process.stdout.write('Rust Desktop opened\n')
    return { status: 0, signal: null }
  }
  syncBuiltinESMExports()
}
