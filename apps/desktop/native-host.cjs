'use strict'

const { spawn } = require('node:child_process')
const { readFile } = require('node:fs/promises')
const { createRequire } = require('node:module')
const { dirname, isAbsolute, posix } = require('node:path')
const { fileURLToPath, pathToFileURL } = require('node:url')
const { createWorkspaceFiles } = require('./workspace-files.cjs')
const { createDesktopTerminals } = require('./desktop-terminals.cjs')
const { createNativeBrowser } = require('./native-browser.cjs')
const { applyPendingElectronImport } = require('./native-profile-import.cjs')
const { createBrowserSmoke } = require('./native-browser-smoke.cjs')
const { createNativeEnvironment } = require('./native-environment.cjs')

const [, , entry, ...args] = process.argv
if (entry === undefined) throw new Error('Desktop Host entry is missing')

async function readWslBrowserLab(path) {
  if (!isAbsolute(path) || path.includes('\0')) throw new Error('The Windows CEF Browser lab overlay requires an absolute path')
  const rows = JSON.parse(await readFile(path, 'utf8'))
  const plugin = rows?.[0]?.insert?.[0]
  if (!Array.isArray(rows) || plugin?.id !== 'browser-lab' || typeof plugin.name !== 'string') {
    throw new Error('The Windows CEF Browser lab overlay is missing its packaged plugin')
  }
  return { rows, source: await readFile(fileURLToPath(plugin.name), 'utf8') }
}

function openWorkspacePath(path, reveal) {
  const command = process.platform === 'win32' ? 'explorer.exe' : process.platform === 'darwin' ? 'open' : 'xdg-open'
  const args = !reveal ? [path] : process.platform === 'win32' ? [`/select,${path}`] : process.platform === 'darwin' ? ['-R', path] : [dirname(path)]
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { windowsHide: true, stdio: 'ignore' })
    child.once('error', reject)
    child.once('spawn', () => { child.unref(); resolve(true) })
  })
}

async function main() {
  const labExecutable = process.env.HYDRA_DESKTOP_CEF_LAB_WORKER
  if (labExecutable !== undefined && (process.platform !== 'win32' || process.arch !== 'x64' || !isAbsolute(labExecutable))) {
    throw new Error('The CEF Browser lab requires an absolute Windows x64 worker path')
  }
  const scopeSource = process.env.HYDRA_DESKTOP_CEF_LAB_WSL_SCOPE
  if (scopeSource !== undefined && labExecutable === undefined) throw new Error('The WSL scope requires a CEF lab worker')
  const cefLabWslScope = scopeSource === undefined ? undefined : JSON.parse(scopeSource)
  const requireHost = createRequire(entry)
  const { desktopNativeRequest, desktopNativeRevealDownload, desktopNativeResolveVolumeRoot, desktopNativeAutofillCrypt, desktopNativeConfirmAutofill, desktopNativeConfirmAnnotation, desktopPort } =
    await import(pathToFileURL(requireHost.resolve('@hydraharness/harness-native-command/desktop-bridge')).href)
  const { scrubbedParentEnv } = await import('@hydraharness/harness-subprocess')
  const transport = desktopPort()
  if (transport === undefined) throw new Error('Native Desktop Host transport is unavailable')
  let parentGone = false
  const port = {
    on: transport.on,
    postMessage(message) { if (!parentGone) transport.postMessage(message) },
  }
  const environment = await createNativeEnvironment(message => port.postMessage(message), { cefLabWslScope })
  const native = environment.selection.value === 'native'
  const nativeLabPatch = labExecutable === undefined ? undefined : process.env.HYDRA_DESKTOP_CEF_LAB_PATCH
  const labPatch = native ? nativeLabPatch : labExecutable === undefined ? undefined : process.env.HYDRA_DESKTOP_CEF_LAB_WSL_PATCH
  const wslLabHome = labExecutable !== undefined && !native ? process.env.HYDRA_DESKTOP_CEF_LAB_WSL_HOME : undefined
  if (labPatch !== undefined && (labPatch.includes('\0')
    || (native ? !isAbsolute(labPatch) : !posix.isAbsolute(labPatch) || posix.normalize(labPatch) !== labPatch))) {
    throw new Error('The CEF Browser lab overlay requires an absolute path in the selected Host environment')
  }
  if (wslLabHome !== undefined && (!posix.isAbsolute(wslLabHome) || posix.normalize(wslLabHome) !== wslLabHome
    || wslLabHome.includes('\0'))) throw new Error('The CEF Browser lab requires an absolute WSL home path')
  const profile = labExecutable === undefined ? environment.browserProfile : environment.labBrowserProfile
  if (labExecutable !== undefined) {
    await applyPendingElectronImport(profile).catch(error => process.stderr.write(`CEF profile import: ${error.message}\n`))
  }
  const benchmarkPath = process.env.HYDRA_CEF_LAB_BENCHMARK_DRIVER
  const fixtureOrigin = benchmarkPath === undefined ? undefined : process.env.HYDRA_CEF_LAB_FIXTURE_ORIGIN
  const fixtureRedirectOrigin = benchmarkPath === undefined ? undefined : process.env.HYDRA_CEF_LAB_FIXTURE_REDIRECT_ORIGIN
  const loopbackOrigin = /^http:\/\/127\.0\.0\.1:\d{1,5}$/u
  if (benchmarkPath !== undefined && (!isAbsolute(benchmarkPath) || !loopbackOrigin.test(fixtureOrigin ?? '')
    || (fixtureRedirectOrigin !== undefined && !loopbackOrigin.test(fixtureRedirectOrigin)))) {
    throw new Error('The BrowserGym driver needs an absolute path and an owned loopback origin')
  }
  const browser = createNativeBrowser(message => port.postMessage(message), scrubbedParentEnv, profile, labExecutable, fixtureOrigin,
    (path, reveal) => {
      if (reveal) return desktopNativeRevealDownload(path, AbortSignal.timeout(10_000))
      return environment.selection.value === 'native' ? desktopNativeRequest('open-path', path, AbortSignal.timeout(10_000))
        : openWorkspacePath(path, false)
    }, fixtureRedirectOrigin,
    { crypt: desktopNativeAutofillCrypt, confirm: desktopNativeConfirmAutofill }, desktopNativeConfirmAnnotation,
    root => desktopNativeResolveVolumeRoot(root, AbortSignal.timeout(4_000)))
  const smokeScenario = process.env.HYDRA_CEF_LAB_SMOKE_FILE_PICKER === '1' ? 'file-picker'
    : process.env.HYDRA_CEF_LAB_SMOKE_OS_DROP === '1' ? 'os-drop'
    : process.env.HYDRA_CEF_LAB_SMOKE_FORMS === '1' ? 'forms'
    : process.env.HYDRA_CEF_LAB_SMOKE_FRAME_FORMS === '1' ? 'frame-forms'
    : process.env.HYDRA_CEF_LAB_SMOKE_DIAGNOSTICS === '1' ? 'diagnostics'
    : process.env.HYDRA_CEF_LAB_SMOKE_NAVIGATION === '1' ? 'navigation'
    : process.env.HYDRA_CEF_LAB_SMOKE_DROP === '1' ? 'drop'
    : process.env.HYDRA_CEF_LAB_SMOKE_SAVE_AS === '1' ? 'save-as'
    : process.env.HYDRA_CEF_LAB_SMOKE_DOWNLOADS === '1' ? 'downloads'
    : process.env.HYDRA_CEF_LAB_SMOKE_UPLOADS === '1' ? 'uploads'
    : process.env.HYDRA_CEF_LAB_SMOKE_MEDIA === '1' ? 'media'
    : process.env.HYDRA_CEF_LAB_SMOKE_PROFILE_DATA === '1' ? 'profile-data'
    : process.env.HYDRA_CEF_LAB_SMOKE_ANNOTATION === '1' ? 'annotation'
    : process.env.HYDRA_CEF_LAB_SMOKE_PAGE_CONTROLS === '1' ? 'page-controls'
    : process.env.HYDRA_CEF_LAB_SMOKE_BOOKMARKS === '1' ? 'bookmarks'
    : process.env.HYDRA_CEF_LAB_SMOKE_FAVICON === '1' ? 'favicon'
    : process.env.HYDRA_CEF_LAB_SMOKE_DOCUMENT_TOOLS === '1' ? 'document-tools'
    : process.env.HYDRA_CEF_LAB_SMOKE_DEVTOOLS === '1' ? 'devtools'
    : process.env.HYDRA_CEF_LAB_SMOKE_PAGE_SHORTCUTS === '1' ? 'page-shortcuts'
    : process.env.HYDRA_CEF_LAB_SMOKE_TAB_SHORTCUTS === '1' ? 'tab-shortcuts'
    : process.env.HYDRA_CEF_LAB_SMOKE_TAB_MENU === '1' ? 'tab-menu'
    : process.env.HYDRA_CEF_LAB_SMOKE_CONTEXT_MENU === '1' ? 'context-menu'
    : process.env.HYDRA_CEF_LAB_SMOKE_AGENT_INPUT === '1' ? 'agent-input'
    : process.env.HYDRA_CEF_LAB_SMOKE_AGENT_POINTER === '1' ? 'agent-pointer'
    : process.env.HYDRA_CEF_LAB_SMOKE_AUTOFILL === '1' ? 'autofill'
    : process.env.HYDRA_CEF_LAB_SMOKE_SITE_PERMISSION_POLICY === '1' ? 'site-permission-policy'
    : process.env.HYDRA_CEF_LAB_SMOKE_SITE_PERMISSIONS === '1' ? 'site-permissions'
    : process.env.HYDRA_CEF_LAB_SMOKE_DIALOGS === '1' ? 'dialogs' : 'browser'
  const browserSmoke = process.env.HYDRA_DESKTOP_BROWSER_SMOKE === '1'
    ? createBrowserSmoke(labExecutable === undefined ? undefined : browser.fromRenderer, smokeScenario, browser.workerPid, profile)
    : undefined
  let origin
  let benchmarkReady = false
  const benchmark = benchmarkPath === undefined ? undefined : await import(pathToFileURL(benchmarkPath).href).then(module =>
    module.startBenchmarkPipe({ browser, hostOrigin: () => benchmarkReady ? origin : undefined, fixtureOrigin,
      finish: () => port.postMessage({ type: 'desktop-native-benchmark-complete' }) }))
  let terminalShell = ''
  const files = createWorkspaceFiles({
    hostOrigin: () => origin,
    environmentLauncher: environment.adapter,
    reveal: path => openWorkspacePath(path, true),
  })
  const terminals = createDesktopTerminals({
    registeredWorkspaceRoot: files.registeredWorkspaceRoot,
    confinedPath: files.confinedPath,
    terminalShell: () => terminalShell,
    sendTerminalEvent(key, event, windowKey) {
      if (closedWindows.has(windowKey)) return
      port.postMessage({ type: 'desktop-native-event', windowKey, event: 'hydra-desktop:terminal-event', value: { terminalId: key.slice(key.indexOf(':') + 1), event } })
    },
  })
  let closing = false
  let preparing
  const closedWindows = new Set()
  const terminalCleanup = new Set()
  function prepareShutdown() {
    if (preparing !== undefined) return preparing
    closing = true
    browserSmoke?.stop()
    const keys = new Set([...terminals.terminals.keys(), ...terminals.terminalTails.keys()])
    const browserStopped = browser.stop().then(() => browserSmoke?.verifyShutdown())
    preparing = Promise.allSettled([benchmark?.close(), browserStopped, ...terminalCleanup, ...[...keys].map(key => terminals.queueTerminal(key, () => terminals.stopTerminal(key)))]).then(async results => {
      const [environmentResult] = await Promise.allSettled([environment.shutdown(!parentGone)])
      results.push(environmentResult)
      for (const result of results) {
        if (result.status === 'rejected') process.stderr.write(`desktop resource shutdown: ${result.reason.message}\n`)
      }
      return results.every(result => result.status === 'fulfilled')
    })
    return preparing
  }
  function parentDisconnected() {
    if (parentGone) return
    parentGone = true
    void prepareShutdown().finally(() => process.exit(1))
  }
  process.stdin.once('end', parentDisconnected)
  process.stdout.on('error', error => {
    if (error.code !== 'EPIPE') throw error
    parentDisconnected()
  })
  if (process.stdin.readableEnded) { parentDisconnected(); return }
  async function terminalOperation(windowKey, operation, value) {
    if (closing || !Number.isSafeInteger(windowKey) || closedWindows.has(windowKey)) throw new Error('terminal is unavailable')
    if (operation === 'list') {
      return [...terminals.terminals].filter(([, record]) => record.owner === windowKey)
        .map(([key, record]) => ({ id: key.slice(key.indexOf(':') + 1), pid: record.instance.pid, shell: record.shellName }))
    }
    const id = terminals.terminalId(value?.terminalId)
    const size = terminals.terminalSize(value?.size)
    if (id === undefined) throw new Error('terminal request is invalid')
    const key = `${windowKey}:${id}`
    switch (operation) {
      case 'start':
        if (size === undefined) throw new Error('terminal size is invalid')
        return await terminals.queueTerminal(key, () => terminals.startTerminal(key, size, value.workspaceId, windowKey, value.cwd))
      case 'stop':
        return await terminals.queueTerminal(key, () => terminals.stopTerminal(key))
      case 'write':
        if (typeof value.data !== 'string' || value.data.length > 65_536) throw new Error('terminal input is invalid')
        terminals.terminals.get(key)?.instance.write(value.data)
        return undefined
      case 'resize':
        if (size === undefined) throw new Error('terminal size is invalid')
        terminals.terminals.get(key)?.instance.resize(size.cols, size.rows)
        return undefined
      default: throw new Error('Unsupported terminal operation')
    }
  }
  const operations = new Map([
    ['root', async root => root],
    ['list', async (root, value) => files.listFiles(root, value.path)],
    ['search', async (root, value) => files.searchFiles(root, value.query)],
    ['read', async (root, value) => files.readWorkspaceFile(root, value.path)],
    ['create', async (root, value) => files.createWorkspaceEntry(root, value.parentPath, value.name, value.kind)],
    ['rename', async (root, value) => files.renameWorkspaceEntry(root, value.path, value.newName)],
    ['move', async (root, value) => files.moveWorkspaceEntry(root, value.path, value.destinationDirectory)],
    ['delete', async (root, value) => files.deleteWorkspaceEntry(root, value.path)],
    ['reveal', async (root, value) => files.revealWorkspaceEntry(root, value.path)],
    ['save', async (root, value) => files.saveWorkspaceFile(root, value.path, value.content, value.expectedVersion)],
    ['format', async (root, value) => files.formatWorkspaceFile(root, value.path, value.content)],
    ['open-system', async (root, value) => openWorkspacePath(await files.confinedPath(root, value.path), false)],
  ])
  port.on('message', message => {
    if (message?.type === 'desktop-native-host-origin' && origin === undefined) {
      origin = message.origin
    }
    if (message?.type === 'desktop-native-benchmark-ready') benchmarkReady = true
    if (message?.type === 'desktop-native-terminal-shell') {
      terminalShell = message.shell
      return
    }
    if (message?.type === 'desktop-native-create-chat') {
      const payload = typeof message.workspaceId === 'string' ? { workspaceId: message.workspaceId } : { projectless: true }
      void files.hostRequest('session.create', payload).then(value => {
        port.postMessage({ type: 'desktop-native-chat-created', sessionId: value.sessionId })
      }, error => { process.stderr.write(`desktop: could not create a popout session: ${error.message}\n`) })
      return
    }
    if (message?.type === 'desktop-native-window-closed') {
      const { windowKey } = message
      if (!Number.isSafeInteger(windowKey) || closedWindows.has(windowKey)) return
      closedWindows.add(windowKey)
      browser.releaseWindow(windowKey)
      const prefix = `${windowKey}:`
      const keys = new Set([...terminals.terminals.keys(), ...terminals.terminalTails.keys()].filter(key => key.startsWith(prefix)))
      const done = Promise.allSettled([...keys].map(key => terminals.queueTerminal(key, () => terminals.stopTerminal(key))))
      terminalCleanup.add(done)
      void done.then(results => {
        terminalCleanup.delete(done)
        const ok = results.every(result => result.status === 'fulfilled')
        if (!ok) process.stderr.write('desktop: did not release every terminal for a closed window\n')
        port.postMessage({ type: 'desktop-native-window-released', windowKey, ok })
      })
      return
    }
    if (message?.type === 'desktop-native-prepare-shutdown') {
      void prepareShutdown().then(ok => port.postMessage({ type: 'desktop-native-prepared-shutdown', ok }))
      return
    }
    if (message?.type === 'shutdown' && environment.selection.value !== 'native') {
      process.exit(0)
    }
    if (message?.type === 'desktop-native-host-forward') {
      environment.forward(message.frame)
      return
    }
    if (message?.type === 'desktop-native-environment') {
      const { requestId, windowKey } = message
      const { adapter } = environment
      const task = message.operation === 'select' ? adapter.select(message.payload)
        : message.operation === 'host-path' ? adapter.hostPath(message.payload) : adapter.status()
      void task.then(value => port.postMessage({ type: 'desktop-native-result', windowKey, requestId, value }), error => {
        port.postMessage({ type: 'desktop-native-result', windowKey, requestId, error: error.message })
      })
      return
    }
    if (message?.type === 'desktop-native-browser-smoke' && browserSmoke !== undefined) {
      const { requestId } = message
      const run = message.operation === 'fixture' ? browserSmoke.openFixture : () => browserSmoke.performAgentAction(message.keyboard === true, message.payload)
      void run().then(value => port.postMessage({ type: 'desktop-native-result', requestId, value }), error => {
        process.stderr.write(`Native Browser smoke: ${error.message}\n`)
        port.postMessage({ type: 'desktop-native-result', requestId, error: error.message })
      })
      return
    }
    if (message?.type === 'desktop-native-browser-agent') {
      browser.fromAgent(message.frame)
      return
    }
    if (message?.type === 'desktop-native-browser-attached') {
      browser.attached(message)
      return
    }
    if (message?.type === 'desktop-native-browser-present') {
      browser.present(message.value)
      return
    }
    if (message?.type === 'desktop-native-browser-renderer') {
      const { requestId, windowKey } = message
      void Promise.resolve(environment.toNative(message.payload)).then(payload => browser.fromRenderer(message.operation, payload, message.windowKey)).then(environment.toHost).then(value => {
        if (requestId !== undefined) port.postMessage({ type: 'desktop-native-result', windowKey, requestId, value })
      }, error => {
        if (requestId !== undefined) port.postMessage({ type: 'desktop-native-result', windowKey, requestId, error: error.message })
        else process.stderr.write(`controlled browser: ${error.message}\n`)
      })
      return
    }
    if (message?.type === 'desktop-native-terminal') {
      const { requestId, windowKey } = message
      void Promise.resolve(environment.toNative(message.payload)).then(payload => terminalOperation(windowKey, message.operation, payload)).then(value => {
        if (requestId !== undefined) port.postMessage({ type: 'desktop-native-result', windowKey, requestId, value })
      }, error => {
        if (requestId !== undefined) port.postMessage({ type: 'desktop-native-result', windowKey, requestId, error: error.message })
      })
      return
    }
    if (message?.type !== 'desktop-native-file') return
    const operation = operations.get(message.operation)
    const { requestId, windowKey } = message
    void (async () => {
      try {
        if (operation === undefined) throw new Error('Unsupported workspace operation')
        const root = await files.registeredWorkspaceRoot(message.payload?.workspaceId)
        const result = await operation(root, await environment.toNative(message.payload))
        const value = message.operation === 'root' ? await environment.adapter.hostPath(result) : await environment.toHost(result)
        port.postMessage({ type: 'desktop-native-result', windowKey, requestId, value })
      } catch (error) {
        port.postMessage({ type: 'desktop-native-result', windowKey, requestId, error: error.message })
      }
    })()
  })
  const browserBackend = labExecutable === undefined ? 'electron' : 'cef'
  if (!native) {
    const browserLab = labPatch === undefined && nativeLabPatch !== undefined ? await readWslBrowserLab(nativeLabPatch) : undefined
    environment.startRemote({ patch: labPatch, browserBackend, labHome: wslLabHome, browserLab })
    return
  }
  process.env.HYDRA_DESKTOP_BROWSER_BACKEND = browserBackend
  process.argv = labPatch === undefined ? [process.execPath, entry, ...args]
    : [process.execPath, entry, args[0], '--patch', labPatch, ...args.slice(1)]
  await import(pathToFileURL(entry).href)
}

void main().catch(error => {
  process.stderr.write(`desktop: ${error.message}\n`)
  process.exit(1)
})
