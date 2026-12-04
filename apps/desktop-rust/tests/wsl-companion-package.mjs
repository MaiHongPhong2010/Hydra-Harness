// Verify the actual extracted native archive or both executable copies in a portable installation.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { dirname, isAbsolute, join } from 'node:path'

function verify(desktop) {
  assert.ok(isAbsolute(desktop), 'Expected an absolute Windows Desktop executable path')
  const executable = readFileSync(desktop)
  assert.equal(executable.toString('ascii', 0, 2), 'MZ', 'Expected a Windows Desktop executable')
  const pe = executable.readUInt32LE(0x3c)
  assert.equal(executable.toString('ascii', pe, pe + 4), 'PE\0\0', 'Expected a PE header')
  const machine = executable.readUInt16LE(pe + 4)
  const arch = machine === 0x8664 ? 'x64' : machine === 0xaa64 ? 'arm64' : undefined
  assert.ok(arch, 'Windows companion packaging supports x64 and ARM64')
  const path = join(dirname(desktop), 'hydra-files-worker-linux-' + arch)
  const companion = readFileSync(path)
  assert.equal(companion.toString('hex', 0, 4), '7f454c46', 'Expected a Linux ELF companion')
  assert.equal(companion[4], 2, 'Expected a 64-bit ELF companion')
  assert.equal(companion[5], 1, 'Expected a little-endian ELF companion')
  assert.equal(companion.readUInt16LE(18), arch === 'x64' ? 62 : 183, 'Companion and native Desktop architectures differ')
  return { executable, companion, arch }
}

const portable = process.env.HYDRA_PORTABLE_ROOT
if (portable) {
  assert.ok(isAbsolute(portable), 'Expected an absolute portable installation path')
  const direct = verify(join(portable, 'Hydra.exe'))
  const cli = verify(join(portable, 'node_modules/@hydraharness/harness/lib/desktop/hydra-desktop-rust.exe'))
  assert.equal(cli.arch, direct.arch)
  assert.deepEqual(cli.executable, direct.executable, 'Portable launch paths contain different Desktop executables')
  assert.deepEqual(cli.companion, direct.companion, 'Portable launch paths contain different Files companions')
  console.log('Windows portable: matching Desktop and Linux Files companions beside both launch paths')
} else {
  verify(process.env.HYDRA_DESKTOP_RUST_BIN ?? '')
  console.log('Windows native archive: Linux Files companion matches the extracted executable')
}
