/** Rust desktop launcher shared by the Desktop subcommand and interactive menu. */

import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { constants } from 'node:os'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

/**
 * Resolve the Rust app next to its CLI, from a checkout, or from the user's PATH.
 * @param cliEntry - Built Hydra CLI entry.
 * @param override - Explicit absolute path for a separately installed binary.
 * @returns Executable path or command name, never a shell fragment.
 */
export function desktopExecutable(cliEntry: string, override?: string): string {
  if (override !== undefined && override !== '') {
    if (!isAbsolute(override)) throw new Error('HYDRA_DESKTOP_RUST_BIN must be an absolute path')
    return override
  }
  const executable = process.platform === 'win32' ? 'hydra-desktop-rust.exe' : 'hydra-desktop-rust'
  const lib = dirname(cliEntry)
  const candidates = [
    join(lib, 'desktop', executable),
    resolve(lib, '../../desktop-rust/target/release', executable),
    resolve(lib, '../../desktop-rust/target/debug', executable),
  ]
  return candidates.find(candidate => existsSync(candidate)) ?? executable
}

/**
 * Start Hydra's Rust desktop app and return its exit status.
 * @param args - Arguments forwarded to the Rust app.
 * @param cliEntry - Built Hydra CLI launched by Rust as its local Web Host.
 * @returns The desktop exit status, or 1 when the binary cannot be started.
 */
export function runDesktop(args: readonly string[], cliEntry = fileURLToPath(new URL('../lib/bin.js', import.meta.url))): number {
  try {
    const executable = desktopExecutable(cliEntry, process.env.HYDRA_DESKTOP_RUST_BIN)
    const env = { ...process.env, HYDRA_DESKTOP_CLI_ENTRY: cliEntry, HYDRA_DESKTOP_NODE: process.execPath }
    const child = spawnSync(executable, args, { stdio: 'inherit', env, windowsHide: false })
    if (child.error !== undefined) throw child.error
    return child.status ?? (child.signal === null ? 1 : 128 + constants.signals[child.signal])
  } catch (error) {
    process.stderr.write(`hydra: could not start Rust Desktop: ${error instanceof Error ? error.message : String(error)}\n`)
    process.stderr.write('Build the Rust Desktop from source or install hydra-desktop-rust on PATH. See the Desktop guide.\n')
    return 1
  }
}
