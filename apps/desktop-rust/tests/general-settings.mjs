import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = realpathSync(mkdtempSync(join(tmpdir(), 'hydra-desktop-general-')))
try {
  const home = join(root, 'home')
  const workspace = join(root, 'workspace')
  const instructions = join(workspace, '.hydra', 'AGENTS.md')
  const gtk = join(root, 'config', 'gtk-3.0')
  mkdirSync(join(workspace, '.hydra'), { recursive: true })
  mkdirSync(join(workspace, 'popout workspace'))
  mkdirSync(gtk, { recursive: true })
  writeFileSync(instructions, 'Workspace instructions.\n')
  writeFileSync(join(workspace, 'popout file.txt'), 'Main workspace file.\n')
  writeFileSync(join(workspace, 'popout workspace', 'popout file.txt'), 'Popout workspace file.\n')
  writeFileSync(join(gtk, 'settings.ini'), '[Settings]\ngtk-application-prefer-dark-theme=true\n')
  for (const phase of ['save', 'reopen']) {
    const result = spawnSync(process.execPath, [
      '--import', 'tsx/esm', 'apps/cli/src/bin.ts', 'desktop', '--smoke-general',
    ], {
      cwd: fileURLToPath(new URL('../../..', import.meta.url)),
      env: {
        ...process.env,
        HOME: root,
        HYDRA_HOME: home,
        XDG_DATA_HOME: join(root, 'data'),
        XDG_CACHE_HOME: join(root, 'cache'),
        XDG_CONFIG_HOME: join(root, 'config'),
        HYDRA_TELEMETRY_DISABLED: '1',
        HYDRA_DESKTOP_GENERAL_FIXTURE: workspace,
        HYDRA_DESKTOP_GENERAL_REOPEN: phase,
        SHELL: '/bin/sh',
      },
      stdio: 'inherit',
      timeout: 120_000,
    })
    if (result.error !== undefined) throw result.error
    assert.equal(result.status, 0, 'desktop General ' + phase + ' smoke failed')
    assert.equal(readFileSync(instructions, 'utf8'), 'Workspace instructions.\n')
    assert.equal(readFileSync(join(workspace, 'popout file.txt'), 'utf8'), 'Main workspace file.\n')
    assert.equal(readFileSync(join(workspace, 'popout workspace', 'popout file.txt'), 'utf8'), 'Saved in the popout.\n')
    assert.equal(readFileSync(join(home, 'AGENTS.md'), 'utf8'), 'Desktop global instructions.\n')
  }
} finally {
  rmSync(root, { recursive: true, force: true })
}
