import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const workspaceOnly = process.argv.includes('--workspace-only')
const root = realpathSync(mkdtempSync(join(tmpdir(), 'hydra-desktop-terminal-')))
const home = join(root, 'home')
const workspace = join(root, 'workspace')
const denied = join(workspace, 'unreadable')
const instructions = [
  [join(workspace, '.hydra', 'AGENTS.md'), 'First workspace instructions.\n'],
  [join(workspace, 'workspace B', '.hydra', 'AGENTS.md'), 'Second workspace instructions.\n'],
]
try {
  mkdirSync(join(workspace, 'workspace B'), { recursive: true })
  mkdirSync(join(workspace, 'workspace C'))
  mkdirSync(join(workspace, 'task folders'))
  if (workspaceOnly) {
    mkdirSync(home)
    writeFileSync(join(home, 'AGENTS.md'), 'Original global instructions.\n')
    for (const [file, contents] of instructions) {
      mkdirSync(dirname(file), { recursive: true })
      writeFileSync(file, contents)
    }
  } else {
    mkdirSync(denied, { mode: 0o000 })
  }
  for (const phase of ['create', 'reopen']) {
    const cli = workspaceOnly ? ['apps/cli/lib/bin.js'] : ['--import', 'tsx/esm', 'apps/cli/src/bin.ts']
    const result = spawnSync(process.execPath, [
      ...cli, 'desktop', '--smoke-terminal-window',
    ], {
      cwd: fileURLToPath(new URL('../../..', import.meta.url)),
      env: {
        ...process.env,
        HYDRA_HOME: home,
        XDG_DATA_HOME: join(root, 'data'),
        XDG_CACHE_HOME: join(root, 'cache'),
        XDG_CONFIG_HOME: join(root, 'config'),
        HYDRA_TELEMETRY_DISABLED: '1',
        HYDRA_DESKTOP_TERMINAL_FIXTURE: workspace,
        HYDRA_DESKTOP_WORKSPACE_REOPEN: phase,
        HYDRA_DESKTOP_WORKSPACE_ONLY: workspaceOnly ? '1' : '',
        HYDRA_TERMINAL_PARITY_SCOPE: 'fixture',
        DESKTOP_PARITY_TOKEN: 'fixture',
        ...(workspaceOnly ? {} : { SHELL: '/bin/sh' }),
        // Keep the in-app chooser even when the test machine has a native picker.
        SSH_TTY: 'hydra-desktop-fixture',
      },
      stdio: 'inherit',
      timeout: 120_000,
    })
    if (result.error !== undefined) throw result.error
    process.exitCode = result.status ?? 1
    if (process.exitCode !== 0) break
    if (workspaceOnly) {
      assert.ok(statSync(join(workspace, 'Workspace created in Hydra')).isDirectory(), 'The selected workspace directory was not created')
      assert.equal(readFileSync(join(home, 'AGENTS.md'), 'utf8'), 'Desktop global instructions.\n')
      for (const [file, contents] of instructions) assert.equal(readFileSync(file, 'utf8'), contents)
    }
  }
} finally {
  if (!workspaceOnly) {
    try { chmodSync(denied, 0o700) }
    catch (error) { if (error.code !== 'ENOENT') throw error }
  }
  rmSync(root, { recursive: true, force: true })
}
