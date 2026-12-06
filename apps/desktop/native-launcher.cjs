'use strict'

const { spawnSync } = require('node:child_process')
const { existsSync } = require('node:fs')
const { join } = require('node:path')

/** Start the Rust shell with the Node executable and Host entry of this installation. */
function nativeDesktopExecutable(cliEntry) {
  const executableName = process.platform === 'win32' ? 'hydra-desktop.exe' : 'hydra-desktop'
  const packaged = join(__dirname, 'bin', executableName)
  const workspace = join(__dirname, '..', '..')
  const built = join(workspace, '.hydra-build', 'desktop-native', 'debug', executableName)
  const executable = process.platform === 'win32' && process.arch === 'x64' && existsSync(packaged) ? packaged : built
  if (!existsSync(executable) || (executable === built && !existsSync(join(workspace, 'pnpm-workspace.yaml')))) {
    throw new Error('Rust Desktop executable is missing. Run the native:build script from the Desktop workspace.')
  }
  if (!existsSync(cliEntry)) throw new Error('Desktop Host is not built. Run pnpm run build from the repository root.')
  return executable
}

function launchEnvironment(cliEntry) {
  return {
    ...process.env,
    HYDRA_DESKTOP_NODE: process.execPath,
    HYDRA_DESKTOP_CLI_ENTRY: cliEntry,
    HYDRA_DESKTOP_HOST: join(__dirname, 'native-host.cjs'),
  }
}

function runNativeDesktop(args, cliEntry) {
  const executable = nativeDesktopExecutable(cliEntry)
  return spawnSync(executable, args, {
    stdio: 'inherit',
    env: launchEnvironment(cliEntry),
  })
}

function installNativeDesktopShortcut(cliEntry) {
  const executable = nativeDesktopExecutable(cliEntry)
  const result = spawnSync(executable, ['--install-shortcut'], {
    encoding: 'utf8', windowsHide: true, env: launchEnvironment(cliEntry),
  })
  if (result.error !== undefined) throw result.error
  if (result.status !== 0) throw new Error(result.stderr.trim() || 'Windows could not create the Hydra Desktop shortcut')
  return result.stdout.trim()
}

if (require.main === module) {
  try {
    const result = runNativeDesktop(process.argv.slice(2), join(require.resolve('@hydraharness/harness/package.json'), '..', 'lib', 'bin.js'))
    if (result.error !== undefined) throw result.error
    process.exitCode = result.status ?? 1
  } catch (error) {
    process.stderr.write(`desktop: ${error.message}\n`)
    process.exitCode = 1
  }
}

module.exports = { runNativeDesktop, installNativeDesktopShortcut }
