/** Native desktop launcher shared by the Desktop subcommand and interactive menu. */

import { spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { constants } from 'node:os'
import { delimiter, dirname, isAbsolute, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

/**
 * Resolve the paired desktop app next to its CLI, from a checkout, or from the user's PATH.
 * @param cliEntry - Built Hydra CLI entry.
 * @param override - Explicit absolute path for a separately installed binary.
 * @returns Absolute executable path.
 * @throws When the override is relative or no desktop and Host pair is available.
 */
export function desktopExecutable(cliEntry: string, override?: string): string {
  if (override !== undefined && override !== '') {
    if (!isAbsolute(override)) throw new Error('HYDRA_DESKTOP_BIN must be an absolute path')
    return override
  }
  const executable = process.platform === 'win32' ? 'hydra-desktop.exe' : 'hydra-desktop'
  const host = process.platform === 'win32' ? 'hydra-harness.exe' : 'hydra-harness'
  const lib = dirname(cliEntry)
  const candidates = [
    join(lib, 'desktop', executable),
    resolve(lib, '../../desktop/target/release', executable),
    resolve(lib, '../../desktop/target/debug', executable),
    ...(process.env.PATH ?? '').split(delimiter)
      .filter(directory => isAbsolute(directory))
      .map(directory => join(directory, executable)),
  ]
  const paired = candidates.find(candidate => existsSync(candidate) && existsSync(join(dirname(candidate), host)))
  if (paired === undefined) throw new Error('No hydra-desktop and hydra-harness pair found. Set HYDRA_DESKTOP_BIN to an absolute executable path')
  return paired
}

/**
 * Start Hydra's desktop app and return its exit status.
 * @param args - Arguments forwarded to the desktop app.
 * @param cliEntry - Built Hydra CLI entry retained for source-preview launches.
 * @returns The desktop exit status, or 1 when the binary cannot be started.
 */
export function runDesktop(args: readonly string[], cliEntry = fileURLToPath(new URL('../lib/bin.js', import.meta.url))): number {
  try {
    const executable = desktopExecutable(cliEntry, process.env.HYDRA_DESKTOP_BIN)
    const env = { ...process.env, HYDRA_DESKTOP_CLI_ENTRY: cliEntry, HYDRA_DESKTOP_NODE: process.execPath }
    const child = spawnSync(executable, args, { stdio: 'inherit', env, windowsHide: false })
    if (child.error !== undefined) throw child.error
    return child.status ?? (child.signal === null ? 1 : 128 + constants.signals[child.signal])
  } catch (error) {
    process.stderr.write(`hydra: could not start Desktop: ${error instanceof Error ? error.message : String(error)}\n`)
    process.stderr.write('Build Desktop from source or install hydra-desktop with hydra-harness on PATH. See the Desktop guide.\n')
    return 1
  }
}
