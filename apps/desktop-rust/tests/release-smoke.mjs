// Run the native release checks against the executable extracted from the archive.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { isAbsolute, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const binary = process.env.HYDRA_DESKTOP_RUST_BIN ?? ''
assert.ok(isAbsolute(binary) && statSync(binary).isFile(), 'Expected an extracted desktop executable')
const cwd = fileURLToPath(new URL('../../..', import.meta.url))
const profile = mkdtempSync(join(tmpdir(), 'Hydra Desktop # '))
const env = { ...process.env, HYDRA_HOME: profile, HYDRA_TELEMETRY_DISABLED: '1' }

function run(args, checkAppKitQuit = false) {
  const result = spawnSync(process.execPath, args, {
    cwd, env, encoding: 'utf8', timeout: 300_000,
    stdio: ['inherit', checkAppKitQuit ? 'pipe' : 'inherit', 'inherit'],
  })
  if (checkAppKitQuit && result.stdout) process.stdout.write(result.stdout)
  if (result.error) throw result.error
  assert.equal(result.status, 0, args.join(' '))
  if (checkAppKitQuit) {
    assert.match(result.stdout, /^hydra desktop rust: AppKit quit reached the window close policy$/m)
  }
}

try {
  const modes = ['--smoke', '--smoke-window', '--smoke-session-window', '--smoke-terminal-window', '--smoke-hotkeys']
  if (process.platform !== 'linux') modes.push('--smoke-zoom')
  for (const mode of modes) {
    run(['apps/cli/lib/bin.js', 'desktop', mode], process.platform === 'darwin' && mode === '--smoke-window')
  }
  run(['apps/desktop-rust/tests/terminal-workspaces.mjs', '--workspace-only'])
  run(['apps/desktop-rust/tests/appearance.mjs'])
  if (process.platform !== 'linux') {
    run(['apps/desktop-rust/tests/files-workspace.mjs'])
    run(['apps/desktop-rust/tests/browser-platform-smoke.mjs'])
  }
  if (process.platform === 'win32') run(['apps/desktop-rust/tests/browser-native-agent-smoke.mjs'])
} finally {
  rmSync(profile, { recursive: true, force: true, maxRetries: 5 })
}
