'use strict'

const { createReadStream } = require('node:fs')
const { join } = require('node:path')
const { createInterface } = require('node:readline')
const { app, BrowserWindow, webContents } = require('electron')

const profile = process.argv[2]
if (!profile) throw new Error('The controlled browser profile is missing')
const engine = join(require.resolve('@hydraharness/harness-browser-electron/package.json'), '..', 'electron-app', 'main.cjs')
const emit = frame => process.stdout.write(`${JSON.stringify(frame)}\n`)
app.setName('Hydra harness')
app.setPath('userData', profile)

// Electron owns only the browser surface and its isolated website views.
const initialized = app.whenReady().then(async () => {
  const window = new BrowserWindow({ width: 640, height: 480, show: false, frame: false, resizable: false, skipTaskbar: true })
  const registered = Promise.withResolvers()
  globalThis.__HYDRA_BROWSER_EMBED__ = {
    window,
    fixtureOrigin: process.env.HYDRA_CEF_LAB_FIXTURE_ORIGIN,
    config: { persistSessionCookies: true, readinessTimeoutMs: 45_000, experimentalScriptExecution: true },
    send: message => emit({ type: 'agent', message }),
    onState() {},
    onAnnotation: value => emit({ type: 'event', event: 'hydra-desktop:browser-annotation', value }),
    openBrowser: () => emit({ type: 'event', event: 'hydra-desktop:panel-shortcut', value: 'browser' }),
    closeBrowser: () => emit({ type: 'event', event: 'hydra-desktop:panel-close', value: 'browser' }),
    register: registered.resolve,
  }
  require(engine)
  const controller = await registered.promise
  let presentation = { visible: false, present: false }
  let shown = false
  function fit() {
    const [width, height] = window.getContentSize()
    controller.setBounds({ x: 0, y: 0, width, height, ...presentation })
  }
  window.on('resize', fit)
  const handle = window.getNativeWindowHandle()
  emit({ type: 'ready', handle: handle.length === 8 ? handle.readBigUInt64LE().toString(16) : handle.readUInt32LE().toString(16) })
  return { window, controller, present(value) {
    presentation = value
    if (value.visible && !shown) {
      // Rust attaches the HWND first. Electron also needs to show its compositor.
      window.showInactive()
      shown = true
    }
    fit()
  } }
})

const input = createInterface({ input: createReadStream(null, { fd: 0, autoClose: false }) })
let stopping = false

async function evaluateFixture(args) {
  const fixture = process.env.HYDRA_CEF_LAB_FIXTURE_ORIGIN
  const url = typeof args?.url === 'string' ? URL.parse(args.url) : null
  if (!fixture || url?.origin !== fixture || typeof args.source !== 'string' || args.source.length > 16_384) {
    throw new Error('The BrowserGym evaluator requires its current owned fixture')
  }
  const pages = webContents.getAllWebContents().filter(contents => contents.getURL() === url.href)
  if (pages.length !== 1) throw new Error('The BrowserGym fixture is not the unique selected page')
  return await pages[0].executeJavaScript(args.source)
}
input.on('line', line => {
  if (stopping || Buffer.byteLength(line) > 8 * 1024 * 1024) return
  let frame
  try { frame = JSON.parse(line) } catch { return }
  void initialized.then(async ({ controller, present }) => {
    try {
      let value
      switch (frame.type) {
        case 'agent': value = await controller.request(frame.message); break
        case 'command': value = frame.method === 'lab_fixture_evaluate'
          ? await evaluateFixture(frame.args) : await controller.command(frame.method, frame.args); break
        case 'cancel': {
          await controller.cancelRequests()
          await Promise.all((controller.getState()?.tabs ?? []).map(tab => controller.command('page_agent_stop', { tabId: tab.id })))
          break
        }
        case 'present': present(frame.value); break
        case 'theme': controller.setTheme(frame.value); break
        default: throw new Error('Unsupported browser worker request')
      }
      if (frame.id !== undefined) emit({ id: frame.id, value })
    } catch (error) {
      if (frame.id !== undefined) emit({ id: frame.id, error: error.message })
      else process.stderr.write(`controlled browser: ${error.message}\n`)
    }
  })
})
input.once('close', () => {
  stopping = true
  void initialized.then(async ({ controller, window }) => {
    await controller.cancelRequests()
    await controller.dispose()
    window.destroy()
    app.quit()
  }, () => app.exit(1)).catch(error => {
    process.stderr.write(`controlled browser shutdown: ${error.message}\n`)
    app.exit(1)
  })
})
void initialized.catch(error => { process.stderr.write(`${error.message}\n`); app.exit(1) })
