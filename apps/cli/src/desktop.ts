/** Native desktop launcher shared by the Desktop subcommand and interactive menu. */

import { spawnSync } from 'node:child_process'
import { existsSync, readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { constants } from 'node:os'
import { delimiter, dirname, isAbsolute, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const installHint = 'Run npm install -g @hydraharness/harness --include=optional or set HYDRA_DESKTOP_BIN to an absolute executable path.'

/** Resolve from the selected CLI, including a global installation selected by npx. */
function npmDesktop(cliEntry: string, executable: string, host: string): string | undefined {
  const name = `@hydraharness/harness-desktop-${process.platform}-${process.arch}`
  const manifest = resolve(dirname(cliEntry), '../package.json')
  if (!existsSync(manifest)) return undefined
  const cli = JSON.parse(readFileSync(manifest, 'utf8')) as { version: string; optionalDependencies?: Record<string, string> }
  if (typeof cli.version !== 'string' || cli.optionalDependencies?.[name] !== cli.version) return undefined
  let path: string
  try {
    path = createRequire(cliEntry).resolve(`${name}/package.json`)
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'MODULE_NOT_FOUND') return undefined
    throw error
  }
  const pkg = JSON.parse(readFileSync(path, 'utf8')) as { name: string; version: string }
  const root = dirname(path)
  if (pkg.name !== name || pkg.version !== cli.version
    || ![executable, host, 'hydra-native.json', 'web-dist/index.html'].every(file => existsSync(join(root, file)))) {
    throw new Error(`Expected a complete ${name}@${cli.version} in ${root}. ${installHint}`)
  }
  return join(root, executable)
}

/**
 * Resolve Desktop from an override, the CLI's platform package, a local build or PATH.
 * @param cliEntry - Built Hydra CLI entry.
 * @param override - Explicit absolute path for a separately installed binary.
 * @returns Absolute executable path.
 * @throws When the override is relative, an installed package is invalid or no pair is available.
 */
export function desktopExecutable(cliEntry: string, override?: string): string {
  if (override !== undefined && override !== '') {
    if (!isAbsolute(override)) throw new Error('HYDRA_DESKTOP_BIN must be an absolute path')
    return override
  }
  const executable = process.platform === 'win32' ? 'hydra-desktop.exe' : 'hydra-desktop'
  const host = process.platform === 'win32' ? 'hydra-harness.exe' : 'hydra-harness'
  const installed = npmDesktop(cliEntry, executable, host)
  if (installed !== undefined) return installed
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
  if (paired === undefined) throw new Error(`No hydra-desktop and hydra-harness pair found. ${installHint}`)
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
    return 1
  }
}
