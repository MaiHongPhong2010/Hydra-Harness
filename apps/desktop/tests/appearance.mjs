// Check the real Host, two WebViews and native appearance across a restart.
import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = mkdtempSync(join(tmpdir(), 'hydra-desktop-appearance-'))
const env = {
  ...process.env,
  HYDRA_HOME: join(root, 'home'),
  HYDRA_TELEMETRY_DISABLED: '1',
  XDG_CONFIG_HOME: join(root, 'config'),
  XDG_DATA_HOME: join(root, 'data'),
  XDG_CACHE_HOME: join(root, 'cache'),
}
try {
  if (process.platform === 'linux') {
    const gtk = join(root, 'config', 'gtk-3.0')
    mkdirSync(gtk, { recursive: true })
    writeFileSync(join(gtk, 'settings.ini'), '[Settings]\ngtk-application-prefer-dark-theme=true\n')
  }
  for (const phase of ['save', 'reopen']) {
    const result = spawnSync(process.execPath, ['apps/cli/lib/bin.js', 'desktop', '--smoke-appearance'], {
      cwd: fileURLToPath(new URL('../../..', import.meta.url)),
      env: { ...env, HYDRA_DESKTOP_APPEARANCE_PHASE: phase },
      stdio: 'inherit',
      timeout: 120_000,
    })
    if (result.error) throw result.error
    assert.equal(result.status, 0, `Appearance ${phase} smoke`)
  }
} finally {
  rmSync(root, { recursive: true, force: true })
}
