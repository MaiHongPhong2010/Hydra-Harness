/** Start the legacy Electron Browser for reference and migration runs. */
import { spawn } from 'node:child_process'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import { BrowserError } from '@hydraharness/harness-browser'
import { launchManagedBrowser } from '@hydraharness/harness-browser-runtime'
import type { BrowserChild, LaunchOptions } from '@hydraharness/harness-browser-runtime'

const MAIN_ENTRY = fileURLToPath(new URL('../electron-app/main.cjs', import.meta.url))

/**
 * Resolve the binary used by Electron reference runs.
 *
 * @param load - module resolver for the installed Electron executable.
 * @returns the Electron binary path.
 */
export function resolveElectronPath(load: NodeJS.Require = createRequire(import.meta.url)): string {
  try {
    return load('electron') as string
  } catch (cause) {
    throw new BrowserError(
      'the legacy browser requires a separately installed `electron` package',
      'BROWSER_UNAVAILABLE',
      { cause },
    )
  }
}

/**
 * Start the Electron reference Browser and wait for its ready message.
 *
 * @param options - transport and lifetime settings for the legacy Browser.
 * @returns a Browser connection once Electron reports it is ready.
 */
export function launchBrowser(options: LaunchOptions): Promise<BrowserChild> {
  return launchManagedBrowser(options, settings =>
    (options.spawnChild ?? spawn)(options.electronPath ?? resolveElectronPath(), [MAIN_ENTRY, JSON.stringify(settings)]))
}
