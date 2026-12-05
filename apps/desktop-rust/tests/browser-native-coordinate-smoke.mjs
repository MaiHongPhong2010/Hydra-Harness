// Real hidden WebView2 coordinate acceptance with private profiles and loopback model results.
import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { createReadStream, existsSync, mkdirSync, mkdtempSync, realpathSync, readdirSync, readFileSync } from 'node:fs'
import { rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { dirname, isAbsolute, join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { promisify } from 'node:util'
import { observeDropSession } from './browser-native-drop-smoke.mjs'
import { coordinateFixture } from './fixtures/browser-native-coordinate-server.mjs'

const desktopProbeSource = `$ErrorActionPreference = 'Stop'
Add-Type -OutputAssembly $env:HYDRA_COORDINATE_PROBE_ASSEMBLY -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class HydraCoordinateDesktop {
  [StructLayout(LayoutKind.Sequential)] public struct Point { public int X; public int Y; }
  public class State { public int? X; public int? Y; public long Foreground; public int Menus; }
  private delegate bool EnumProc(IntPtr hwnd, IntPtr parameter);
  [DllImport("user32.dll", SetLastError=true)] private static extern bool GetCursorPos(out Point point);
  [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
  [DllImport("kernel32.dll")] private static extern uint GetCurrentThreadId();
  [DllImport("kernel32.dll")] private static extern void SetLastError(uint error);
  [DllImport("user32.dll", SetLastError=true)] private static extern IntPtr GetThreadDesktop(uint thread);
  [DllImport("user32.dll", SetLastError=true)] private static extern bool EnumDesktopWindows(IntPtr desktop, EnumProc callback, IntPtr parameter);
  [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr hwnd);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] private static extern int GetClassName(IntPtr hwnd, StringBuilder name, int count);
  public static State Read(bool cursor) {
    State state = new State { Foreground=GetForegroundWindow().ToInt64() };
    if (cursor) {
      Point point;
      if (!GetCursorPos(out point)) {
        int code=Marshal.GetLastWin32Error();
        throw new System.ComponentModel.Win32Exception(code, "Windows cursor proof requires access to the input desktop; Win32=" + code);
      }
      state.X=point.X; state.Y=point.Y;
    }
    IntPtr desktop = GetThreadDesktop(GetCurrentThreadId());
    if (desktop==IntPtr.Zero) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error(), "Could not identify the runner desktop");
    state.Menus=CountMenus(desktop);
    return state;
  }
  private static int CountMenus(IntPtr desktop) {
    int menus=0;
    SetLastError(0);
    bool complete = EnumDesktopWindows(desktop, (window, parameter) => {
      StringBuilder name = new StringBuilder(128);
      GetClassName(window, name, name.Capacity);
      if (IsWindowVisible(window) && name.ToString()=="#32768") menus++;
      return true;
    }, IntPtr.Zero);
    int error=Marshal.GetLastWin32Error();
    if (!complete && error!=0) throw new System.ComponentModel.Win32Exception(error, "Could not inspect Windows popup menus");
    return menus;
  }
}
'@`

/** Compile the read-only desktop menu probe in the caller's disposable directory. */
export async function compileDesktopProbe(environment) {
  await promisify(execFile)('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', desktopProbeSource], {
    windowsHide: true, env: environment, timeout: 15_000,
  })
  assert.ok(existsSync(environment.HYDRA_COORDINATE_PROBE_ASSEMBLY), 'The read-only desktop probe was not compiled')
}

export async function coordinateDesktopState(environment, cursor = false) {
  const script = `$ErrorActionPreference = 'Stop'
Add-Type -Path $env:HYDRA_COORDINATE_PROBE_ASSEMBLY
[HydraCoordinateDesktop]::Read($env:HYDRA_COORDINATE_CURSOR_PROOF -eq '1') | ConvertTo-Json -Compress`
  const { stdout } = await promisify(execFile)('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script], {
    windowsHide: true, env: { ...environment, HYDRA_COORDINATE_CURSOR_PROOF: cursor ? '1' : '0' }, timeout: 15_000,
  })
  const state = JSON.parse(stdout.trim())
  assert.ok(['Foreground', 'Menus', ...(cursor ? ['X', 'Y'] : [])].every(key => Number.isSafeInteger(state[key])))
  return state
}

async function verifyScreenshots(home, environment) {
  const output = join(home, 'hydra-browser-output')
  const files = readdirSync(output, { recursive: true })
  const readScreenshot = filename => {
    const matches = files.filter(file => file.endsWith(filename))
    assert.equal(matches.length, 1, filename)
    const path = join(output, matches[0])
    const png = readFileSync(path)
    assert.equal(png.toString('ascii', 12, 16), 'IHDR')
    return { path, width: png.readUInt32BE(16), height: png.readUInt32BE(20) }
  }
  const viewport = readScreenshot('coordinate-reference.png')
  const canvas = readScreenshot('coordinate-canvas.png')
  const document = readScreenshot('coordinate-document.png')
  assert.ok(document.height / document.width > viewport.height / viewport.width * 1.5)
  assert.ok(Math.abs(canvas.width / canvas.height - 32 / 20) < 0.12)
  const command = `Add-Type -AssemblyName System.Drawing
$bitmap=[Drawing.Bitmap]::new($env:HYDRA_FIXTURE_PNG)
try {
  $pixel=$bitmap.GetPixel([int]($bitmap.Width / 2),[int]($bitmap.Height / 2))
  @([int]$pixel.R,[int]$pixel.G,[int]$pixel.B) | ConvertTo-Json -Compress
} finally { $bitmap.Dispose() }`
  const { stdout } = await promisify(execFile)('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', command], {
    windowsHide: true, env: { ...environment, HYDRA_FIXTURE_PNG: canvas.path }, timeout: 15_000,
  })
  assert.deepEqual(JSON.parse(stdout.trim()), [33, 101, 207], 'Clipped PNG must contain the assigned tab canvas')
  return { viewport: [viewport.width, viewport.height], clip: [canvas.width, canvas.height],
    fullPage: [document.width, document.height], canvasPixelVerified: true }
}

async function main() {
  assert.equal(process.platform, 'win32')
  const cursorProof = process.env.HYDRA_TEST_BROWSER_COORDINATE_OS_PROOF
  assert.ok(cursorProof === undefined || cursorProof === '0' || cursorProof === '1')
  const proveCursor = cursorProof === '1'
  const cli = process.env.HYDRA_TEST_CLI_ENTRY
  const native = process.env.HYDRA_DESKTOP_RUST_BIN
  assert.ok(cli && native && isAbsolute(cli) && isAbsolute(native) && existsSync(cli) && existsSync(native),
    'Set explicit candidate CLI and native executable paths')
  const scratch = process.env.HYDRA_TEST_BROWSER_COORDINATE_ROOT ?? tmpdir()
  assert.ok(isAbsolute(scratch))
  mkdirSync(scratch, { recursive: true })
  const parent = realpathSync(scratch)
  const home = mkdtempSync(join(parent, 'Hydra Coordinate '))
  const environment = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    !/^(HYDRA_|WEBVIEW2_|NODE_OPTIONS$)|KEY|TOKEN|PASSWORD|SECRET/iu.test(name)))
  Object.assign(environment, { TEMP: home, TMP: home, TMPDIR: home,
    HYDRA_COORDINATE_PROBE_ASSEMBLY: join(home, 'coordinate-desktop-probe.dll') })
  let desktop
  const observations = []
  const fixture = coordinateFixture({ onVerify: async phase => {
    const current = await coordinateDesktopState(environment, proveCursor)
    assert.equal(current.Menus, desktop.Menus, 'Coordinate input exposed a native popup during ' + phase)
    if (proveCursor) assert.deepEqual(current, desktop, 'Coordinate input moved the OS pointer or foreground during ' + phase)
    observations.push(phase)
  } })
  const sha = async path => { const hash = createHash('sha256'); for await (const chunk of createReadStream(path)) hash.update(chunk); return hash.digest('hex') }
  const sources = [native, cli, fileURLToPath(import.meta.url), fileURLToPath(new URL('./fixtures/browser-native-coordinate-server.mjs', import.meta.url))]
  let hashes
  let proof
  try {
    await compileDesktopProbe(environment)
    desktop = await coordinateDesktopState(environment, proveCursor)
    hashes = await Promise.all(sources.map(sha))
    fixture.server.listen(0, '127.0.0.1')
    await once(fixture.server, 'listening')
    const base = 'http://127.0.0.1:' + fixture.server.address().port
    const { stdout, stderr } = await promisify(execFile)(process.execPath, [cli, 'desktop', '--smoke-browser-hidden'], {
      windowsHide: true, cwd: home, timeout: 240_000,
      env: { ...environment, HYDRA_DESKTOP_RUST_BIN: native, HYDRA_HOME: home, HYDRA_AGENTS_HOME: join(home, '.agents'),
        HYDRA_TELEMETRY_DISABLED: '1', WEBVIEW2_USER_DATA_FOLDER: join(home, 'sdk-profile'),
        DEEPSEEK_API_KEY: 'coordinate-loopback-fixture', DEEPSEEK_BASE_URL: base,
        HYDRA_DESKTOP_BROWSER_FIXTURE: base + '/', HYDRA_DESKTOP_BROWSER_COOKIE_PHASE: 'agent-coordinate' },
    })
    process.stdout.write(stdout); process.stderr.write(stderr)
    assert.match(stdout, /hidden WebView2 Browser agent smoke passed/u)
    proof = fixture.check()
    const replay = observeDropSession(home, fixture.toolResults)
    proof.coordinateResultsReplayed = replay.dropResultsReplayed
    assert.equal(proof.coordinateResultsReplayed, 17)
    proof.backgroundScreenshots = await verifyScreenshots(home, environment)
    assert.equal(observations.length, 15)
    const after = await coordinateDesktopState(environment, proveCursor)
    assert.equal(after.Menus, desktop.Menus)
    if (proveCursor) assert.deepEqual(after, desktop)
    assert.deepEqual(await Promise.all(sources.map(sha)), hashes)
  } catch (error) {
    if (error.stdout) process.stdout.write(error.stdout)
    if (error.stderr) process.stderr.write(error.stderr)
    if (fixture.failure) throw fixture.failure
    throw error
  } finally {
    await fixture.close()
    assert.equal(dirname(home), parent)
    await rm(home, { recursive: true, force: true, maxRetries: 25, retryDelay: 200 })
  }
  assert.equal(existsSync(home), false)
  console.log(JSON.stringify({ event: 'native-coordinate-accepted', nativeSha256: hashes[0], cliEntrySha256: hashes[1],
    driverSha256: hashes[2], serverSha256: hashes[3], ...proof, nativePopupSamplesUnchanged: true,
    osPointerAndForegroundPreserved: proveCursor ? true : null, privateProfileRemoved: true }))
  console.log('Windows Browser verified trusted coordinate buttons/counts, background canvas, sensitive targets, replacement and takeover.')
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main()
