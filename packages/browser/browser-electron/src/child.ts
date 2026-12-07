/** Electron transport for the shared managed Browser connection. @module */
import { spawn } from 'node:child_process'
import { createRequire } from 'node:module'
import { fileURLToPath } from 'node:url'
import { desktopPort } from '@hydraharness/harness-native-command/desktop-bridge'
import { BrowserError } from '@hydraharness/harness-browser'
import { launchManagedBrowser } from '@hydraharness/harness-browser-runtime'
import type { BrowserChild, LaunchOptions } from '@hydraharness/harness-browser-runtime'

export type {
  BrowserChild, BrowserChildProcess, LaunchOptions, PageAgentLlmRequest,
} from '@hydraharness/harness-browser-runtime'

/** Electron entry shipped beside this package's lib directory. */
const MAIN_ENTRY = fileURLToPath(new URL('../electron-app/main.cjs', import.meta.url))

/**
 * Locate the Electron binary the `electron` package downloaded.
 * @param load - module resolver; the parameter exists so the miss can be tested.
 * @returns absolute path to the executable.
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
 * Start the Electron transport with the legacy desktop channel.
 * @param options - profile, deadlines and owning-session callbacks.
 * @returns the connection once its browser is ready.
 */
export async function launchBrowser(options: LaunchOptions): Promise<BrowserChild> {
  return launchManagedBrowser(
    options,
    settings => (options.spawnChild ?? spawn)(options.electronPath ?? resolveElectronPath(), [MAIN_ENTRY, JSON.stringify(settings)]),
    desktopPort,
  )
}
