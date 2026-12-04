import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

test('native and portable packages require a Linux companion matching each Windows executable', () => {
  const folder = mkdtempSync(join(tmpdir(), 'Hydra companion # '))
  const script = fileURLToPath(new URL('./wsl-companion-package.mjs', import.meta.url))
  const native = join(folder, 'hydra-desktop-rust.exe')
  const exe = machine => {
    const bytes = Buffer.alloc(128)
    bytes.write('MZ'); bytes.writeUInt32LE(64, 0x3c); bytes.write('PE\0\0', 64); bytes.writeUInt16LE(machine, 68)
    return bytes
  }
  const elf = machine => {
    const bytes = Buffer.alloc(64)
    bytes.write('7f454c46', 0, 'hex'); bytes[4] = 2; bytes[5] = 1; bytes.writeUInt16LE(machine, 18)
    return bytes
  }
  const run = (portable = false) => spawnSync(process.execPath, [script], {
    env: { ...process.env, HYDRA_DESKTOP_RUST_BIN: native, HYDRA_PORTABLE_ROOT: portable ? folder : '' },
    encoding: 'utf8', windowsHide: true,
  })
  try {
    writeFileSync(native, exe(0x8664))
    assert.notEqual(run().status, 0, 'missing companion must fail')
    writeFileSync(join(folder, 'hydra-files-worker-linux-x64'), elf(183))
    assert.notEqual(run().status, 0, 'wrong Linux architecture must fail')
    writeFileSync(join(folder, 'hydra-files-worker-linux-x64'), elf(62))
    assert.equal(run().status, 0)
    writeFileSync(native, exe(0xaa64))
    writeFileSync(join(folder, 'hydra-files-worker-linux-arm64'), elf(183))
    assert.equal(run().status, 0)
    writeFileSync(join(folder, 'Hydra.exe'), exe(0x8664))
    const cli = join(folder, 'node_modules/@hydraharness/harness/lib/desktop')
    mkdirSync(cli, { recursive: true })
    writeFileSync(join(cli, 'hydra-desktop-rust.exe'), exe(0x8664))
    assert.notEqual(run(true).status, 0, 'portable CLI launch must include its own sibling companion')
    writeFileSync(join(cli, 'hydra-files-worker-linux-x64'), elf(62))
    assert.equal(run(true).status, 0)
  } finally {
    rmSync(folder, { recursive: true, force: true })
  }
})
