import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { delimiter, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = realpathSync(mkdtempSync(join(tmpdir(), 'hydra-desktop-files-')))
const links = [join(root, 'workspace', 'outside-link'), join(root, 'workspace', 'delete-tree', 'outside-link')]
try {
  const pointer = process.argv[2]
  const linux = process.platform === 'linux'
  assert.ok(pointer === undefined || pointer === 'x11' || pointer === 'wayland', 'expected x11 or wayland')
  assert.ok(pointer === undefined || linux, 'pointer driving requires Linux')
  const realSystem = process.argv[3] === '--system'
  assert.ok(process.argv[3] === undefined || pointer !== undefined && realSystem, 'expected --system with a display backend')
  const workspace = join(root, 'workspace')
  const outside = join(root, 'outside')
  const bin = join(root, 'bin')
  const openerLog = join(root, 'opener.log')
  const config = join(root, 'config')
  const runtime = join(root, 'runtime')
  mkdirSync(join(workspace, 'files-src'), { recursive: true })
  mkdirSync(join(workspace, 'files-target'))
  mkdirSync(join(workspace, 'delete-tree'))
  mkdirSync(outside)
  mkdirSync(bin)
  if (pointer !== undefined) mkdirSync(runtime, { mode: 0o700 })
  writeFileSync(join(outside, 'outside-only.txt'), 'outside the workspace\n')
  for (const link of links) symlinkSync(outside, link, process.platform === 'win32' ? 'junction' : 'dir')
  writeFileSync(join(workspace, 'bom-crlf.txt'), '\ufeffone\r\ntwo\r\n', { mode: 0o640 })
  if (realSystem) {
    mkdirSync(config)
    writeFileSync(join(config, 'mimeapps.list'), '[Default Applications]\ntext/plain=org.kde.kate.desktop;\n')
    writeFileSync(join(workspace, 'system target.txt'), 'File chosen for the KDE association.\n')
  } else if (linux) {
    writeFileSync(join(bin, 'gdbus'), '#!/bin/sh\nexit 1\n', { mode: 0o700 })
    writeFileSync(join(bin, 'xdg-open'), '#!/bin/sh\nprintf "%s\\n" "$1" >> "$HYDRA_FILE_OPENER_LOG"\n', { mode: 0o700 })
  }
  const cli = linux ? ['--import', 'tsx/esm', 'apps/cli/src/bin.ts'] : ['apps/cli/lib/bin.js']
  const desktop = [process.execPath, ...cli, 'desktop', '--smoke-files-window']
  const driver = ['/usr/bin/python3', '-B', 'apps/desktop-rust/tests/files-pointer.py', ...desktop]
  const command = pointer === undefined ? desktop
    : ['xvfb-run', '-a', '-s', '-screen 0 1520x1024x24', 'dbus-run-session', '--', ...driver]
  const result = spawnSync(command[0], command.slice(1), {
    cwd: fileURLToPath(new URL('../../..', import.meta.url)),
    env: {
      ...process.env,
      HOME: root,
      HYDRA_HOME: join(root, 'home'),
      XDG_DATA_HOME: join(root, 'data'),
      XDG_CACHE_HOME: join(root, 'cache'),
      XDG_CONFIG_HOME: config,
      HYDRA_TELEMETRY_DISABLED: '1',
      HYDRA_DESKTOP_FILES_FIXTURE: workspace,
      HYDRA_DESKTOP_FILES_PHYSICAL: pointer ?? '',
      HYDRA_DESKTOP_FILES_REAL_SYSTEM: realSystem ? '1' : '0',
      ...(pointer === undefined ? {} : { GDK_BACKEND: pointer, XDG_RUNTIME_DIR: runtime, XDG_SESSION_TYPE: pointer,
        WAYLAND_DISPLAY: pointer === 'wayland' ? 'hydra-files' : '', GTK_MODULES: '' }),
      ...(realSystem ? { QT_QPA_PLATFORM: pointer === 'wayland' ? 'wayland' : 'xcb',
        QT_LINUX_ACCESSIBILITY_ALWAYS_ON: '1', XDG_CURRENT_DESKTOP: 'KDE', KDE_SESSION_VERSION: '6', LANG: 'C.UTF-8' } : {}),
      HYDRA_FILE_OPENER_LOG: openerLog,
      PATH: bin + delimiter + process.env.PATH,
    },
    stdio: 'inherit',
    timeout: 120_000,
  })
  if (result.error !== undefined) throw result.error
  process.exitCode = result.status ?? 1
  if (process.exitCode === 0) {
    const moved = join(workspace, 'files-target', 'files-renamed')
    assert.equal(readFileSync(join(moved, 'b.ts'), 'utf8'), 'first saved\n')
    assert.equal(readFileSync(join(workspace, 'bom-crlf.txt'), 'utf8'), '\ufeffone\r\ntwo\r\nthree\r\n')
    assert.equal(readFileSync(join(outside, 'outside-only.txt'), 'utf8'), 'outside the workspace\n')
    if (linux && !realSystem) assert.equal(readFileSync(openerLog, 'utf8'), [join(moved, 'b.ts'), moved, ''].join('\n'))
  }
} finally {
  for (const link of links) {
    try { unlinkSync(link) }
    catch (error) { if (error.code !== 'ENOENT') throw error }
  }
  rmSync(root, { recursive: true, force: true, maxRetries: 5 })
}
