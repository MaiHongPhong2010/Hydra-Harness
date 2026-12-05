// Windows menu sampling only. This test starts no browser and never reads the system pointer.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { promisify } from 'node:util'
import { compileDesktopProbe, coordinateDesktopState } from './browser-native-coordinate-smoke.mjs'

const source = await readFile(new URL('./browser-native-coordinate-smoke.mjs', import.meta.url), 'utf8')

test('menu sampling enumerates the runner desktop and preserves native enumeration failures', () => {
  assert.match(source, /GetThreadDesktop\(GetCurrentThreadId\(\)\)/u)
  assert.match(source, /SetLastError\(0\);\s*bool complete = EnumDesktopWindows\(desktop,/u)
  assert.match(source, /if \(!complete && error!=0\) throw new System\.ComponentModel\.Win32Exception/u)
  assert.doesNotMatch(source, /extern bool EnumWindows\(/u)
})

test('Windows menu sampling accepts an empty desktop, handles an owned hidden window and rejects an invalid desktop',
  { skip: process.platform !== 'win32' }, async t => {
    const home = await mkdtemp(join(tmpdir(), 'Hydra Menu Probe '))
    t.after(() => rm(home, { recursive: true, force: true, maxRetries: 30, retryDelay: 100 }))
    const environment = { ...process.env, HYDRA_COORDINATE_PROBE_ASSEMBLY: join(home, 'probe.dll') }
    await compileDesktopProbe(environment)
    const state = await coordinateDesktopState(environment)
    assert.equal(state.Menus, 0)
    assert.equal(state.X, null)
    assert.equal(state.Y, null)
    const script = `$ErrorActionPreference = 'Stop'
Add-Type -Path $env:HYDRA_COORDINATE_PROBE_ASSEMBLY
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class OwnedCoordinateWindow {
  [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)] public static extern IntPtr CreateWindowEx(uint extended, string kind, string name, uint style, int x, int y, int width, int height, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr parameter);
  [DllImport("user32.dll", SetLastError=true)] public static extern bool DestroyWindow(IntPtr window);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
}
'@
$window=[OwnedCoordinateWindow]::CreateWindowEx(0,'STATIC','Hydra owned menu probe',0,0,0,1,1,[IntPtr]::Zero,[IntPtr]::Zero,[IntPtr]::Zero,[IntPtr]::Zero)
if($window -eq [IntPtr]::Zero){throw 'Owned hidden window could not be created'}
try {
  if([OwnedCoordinateWindow]::IsWindowVisible($window)){throw 'Owned test window became visible'}
  $observed=[HydraCoordinateDesktop]::Read($false)
  $method=[HydraCoordinateDesktop].GetMethod('CountMenus',[Reflection.BindingFlags]'NonPublic,Static')
  $rejected=$false
  try { $method.Invoke($null,@([IntPtr]::new(-1))) } catch {
    $errorObject=$_.Exception
    while($errorObject.InnerException){$errorObject=$errorObject.InnerException}
    if($errorObject -isnot [ComponentModel.Win32Exception] -or $errorObject.NativeErrorCode -eq 0){throw}
    $rejected=$true
  }
  if(!$rejected){throw 'Invalid desktop was accepted'}
  @{hiddenWindow=$true;invalidDesktopRejected=$rejected;menus=$observed.Menus} | ConvertTo-Json -Compress
} finally {
  if(![OwnedCoordinateWindow]::DestroyWindow($window)){throw 'Owned hidden window did not close'}
}`
    const { stdout } = await promisify(execFile)('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script],
      { windowsHide: true, env: environment, timeout: 15_000 })
    const observed = JSON.parse(stdout.trim())
    assert.equal(observed.hiddenWindow, true)
    assert.equal(observed.invalidDesktopRejected, true)
    assert.equal(observed.menus, 0)
  })
