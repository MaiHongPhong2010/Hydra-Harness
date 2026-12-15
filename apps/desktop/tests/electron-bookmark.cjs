const assert = require('node:assert/strict')
const { spawnSync } = require('node:child_process')
const { mkdir, readFile } = require('node:fs/promises')
const { join } = require('node:path')
const { setTimeout: delay } = require('node:timers/promises')
const { app, BrowserWindow, clipboard, Menu, nativeTheme, webContents } = require('electron')

const [baseline, profile, url, phase] = process.argv.slice(2)
app.setPath('userData', profile)
if (phase === 'media-permissions') app.commandLine.appendSwitch('use-fake-device-for-media-stream')
if (phase.startsWith('rollback-')) app.commandLine.appendSwitch('password-store', 'basic')
let unansweredMediaRequests = 0

const ready = new Promise(resolve => {
  globalThis.__HYDRA_BROWSER_EMBED__ = {
    config: { show: false, navigationPolicy: 'allow', downloadPolicy: 'allow',
      ...(phase === 'website-menu' ? { downloadDirectory: join(profile, 'downloads') } : {}) },
    register: resolve,
    send(message) {
      if (phase !== 'media-permissions' || message.event !== 'browser:permission' || message.request.kind !== 'media') return
      ++unansweredMediaRequests
      void ready.then(controller => controller.request({ method: 'browser_permission_response', args: { id: message.id } }))
    },
    onState() {},
  }
})
require(join(baseline, 'packages/browser/browser-electron/electron-app/main.cjs'))

async function until(probe) {
  for (let attempt = 0; attempt < 200; attempt++) {
    const result = await probe()
    if (result) return result
    await delay(40)
  }
  throw new Error('Electron Browser controls did not become ready')
}

async function findFixture(chrome, controller) {
  await controller.command('open_new_tab', { url })
  await chrome.executeJavaScript(`
    document.getElementById('find-toggle').click()
    const input = document.getElementById('find-input')
    input.value = 'FIND NEEDLE'
    input.dispatchEvent(new Event('input', { bubbles: true }))
  `)
  const status = async (expected) => {
    let actual
    await until(async () => {
      actual = await chrome.executeJavaScript("document.getElementById('find-count').textContent")
      return actual === expected
    }).catch(() => { assert.equal(actual, expected, 'Electron find counter') })
  }
  const position = async (expected) => {
    let actual
    await until(async () => {
      const response = await fetch(new URL('/find-position?engine=electron', url))
      actual = await response.text()
      return actual === String(expected)
    }).catch(() => { assert.equal(actual, String(expected), 'Electron visible match') })
  }
  await status('1/3')
  await chrome.executeJavaScript("document.getElementById('find-next').click()")
  await status('2/3')
  await position(2)
  await chrome.executeJavaScript("document.getElementById('find-prev').click()")
  await status('1/3')
  await position(1)
  await chrome.executeJavaScript("document.getElementById('find-prev').click()")
  await delay(500)
  await status('1/3')
  await position(1)
  await chrome.executeJavaScript(`
    const field = document.getElementById('find-input')
    field.value = ''
    field.dispatchEvent(new Event('input', { bubbles: true }))
  `)
  await status('0/0')
}

async function zoomFixture(chrome, controller) {
  const open = async (target) => {
    await controller.command('open_new_tab', { url: target })
    return until(() => webContents.getAllWebContents().find(view => view.getURL() === target))
  }
  const zoom = (view, percent) => until(() => Math.round(view.getZoomFactor() * 100) === percent)
  const audio = process.env.HYDRA_DESKTOP_BROWSER_AUDIO === '1'
  const first = await open(url + (audio ? '&audio=1&engine=electron' : ''))
  if (phase === 'zoom-seed') {
    await zoom(first, 100)
    const width = await first.executeJavaScript('innerWidth')
    first.focus()
    for (const type of ['keyDown', 'keyUp']) first.sendInputEvent({ type, keyCode: '=', modifiers: ['control'] })
    await zoom(first, 110)
    await until(async () => await first.executeJavaScript('innerWidth') < width)
    await until(() => chrome.executeJavaScript("document.getElementById('zoom-badge').textContent === '110%'"))
    if (audio) {
      for (const type of ['mouseDown', 'mouseUp']) {
        first.sendInputEvent({ type, x: 120, y: 120, button: 'left', clickCount: 1 })
      }
      await until(() => first.isCurrentlyAudible())
    }
    const second = await open(url.replace('tab=first', 'tab=second'))
    await zoom(second, 110)
    if (audio) {
      const speaker = (title) => chrome.executeJavaScript(`
        (() => {
          const button = document.querySelector(${JSON.stringify(`.tab-audio[title="${title}"]`)})
          if (!button) return false
          button.click()
          return true
        })()
      `)
      await until(() => speaker('Mute tab'))
      await until(() => first.isAudioMuted())
      assert.equal(second.isAudioMuted(), false)
      await until(() => speaker('Unmute tab'))
      await until(() => !first.isAudioMuted())
      console.log('Electron muted and unmuted the playing background tab independently')
    }
    await zoom(await open(url.replace('localhost', '127.0.0.1')), 100)
  } else {
    await zoom(first, 110)
  }
}

async function appearanceFixture(chrome, controller) {
  await controller.command('open_new_tab', { url })
  const page = await until(() => webContents.getAllWebContents().find(view => view.getURL() === url))
  const pageDark = () => page.executeJavaScript("matchMedia('(prefers-color-scheme: dark)').matches")
  for (const scheme of ['dark', 'light']) {
    nativeTheme.themeSource = scheme === 'dark' ? 'light' : 'dark'
    await until(async () => await pageDark() === (scheme === 'light'))
    const background = scheme === 'dark' ? 'rgb(12, 12, 12)' : 'rgb(245, 245, 245)'
    const colors = Object.fromEntries(['shell', 'tabstrip', 'surface', 'text', 'muted', 'hover',
      'border', 'accent', 'accentText', 'omnibox', 'status'].map(name => [name, background]))
    controller.setTheme({ colorScheme: scheme, colors })
    await until(() => chrome.executeJavaScript(`
      document.documentElement.style.colorScheme === ${JSON.stringify(scheme)}
        && getComputedStyle(document.querySelector('.tabs')).backgroundColor === ${JSON.stringify(background)}
    `))
    assert.equal(await pageDark(), scheme === 'light', 'Browser palette changed website appearance')
  }
  controller.setTheme(null)
  await until(() => chrome.executeJavaScript("document.documentElement.style.colorScheme === 'dark'"))
  assert.equal(await pageDark(), true)
  console.log('Electron Browser chrome followed Hydra appearance. The page followed the system.')
}

async function mediaPermissionsFixture(controller) {
  const capture = async target => {
    await controller.command('open_new_tab', { url: target })
    const page = await until(() => webContents.getAllWebContents().find(view => view.getURL() === target && !view.isLoadingMainFrame()))
    return page.executeJavaScript(`
      navigator.mediaDevices.getUserMedia({ audio: true, video: true }).then(stream => {
        const tracks = stream.getTracks()
        const kinds = tracks.map(track => track.kind).sort()
        tracks.forEach(track => track.stop())
        return kinds
      }, error => error.name)
    `)
  }
  const origin = new URL(url).origin
  assert.equal(await capture(url + '#unconfigured'), 'NotAllowedError')
  assert.equal(unansweredMediaRequests, 1)
  await controller.command('set_browser_site', { origin, access: 'allow', media: 'allow' })
  assert.deepEqual(await capture(url + '#allowed'), ['audio', 'video'])
  assert.equal(unansweredMediaRequests, 1)
  const otherOrigin = new URL(url)
  otherOrigin.hostname = 'localhost'
  assert.equal(await capture(otherOrigin.href), 'NotAllowedError')
  assert.equal(unansweredMediaRequests, 2)
  await controller.command('set_browser_site', { origin, access: 'allow', media: 'block' })
  assert.equal(await capture(url + '#blocked'), 'NotAllowedError')
  assert.equal(unansweredMediaRequests, 2)
  console.log('Electron granted fake camera and microphone only to the saved origin and denied unconfigured and blocked origins.')
}

async function keyboardFixture(chrome, controller) {
  const shell = BrowserWindow.getAllWindows()[0]
  const state = () => controller.getState()
  const press = (view, keyCode, modifiers = ['control']) => {
    view.focus()
    for (const type of ['keyDown', 'keyUp']) view.sendInputEvent({ type, keyCode, modifiers })
  }
  const blank = state().activeTabId
  await controller.command('open_new_tab', { url })
  const page = await until(() => webContents.getAllWebContents().find(view => view.getURL() === url))
  const first = state().activeTabId
  await controller.command('close_tab', { tabId: blank })
  press(page, 'L')
  await until(() => chrome.executeJavaScript(`
    document.activeElement.id === 'omnibox' && document.activeElement.selectionStart === 0
      && document.activeElement.selectionEnd === document.activeElement.value.length
  `))
  press(chrome, 'T')
  const second = await until(() => state().tabs.length === 2 && state().activeTabId)
  press(chrome, 'T')
  const third = await until(() => state().tabs.length === 3 && state().activeTabId)
  for (const [key, modifiers, active] of [
    ['1', ['control'], first], ['Tab', ['control', 'shift'], third], ['Tab', ['control'], first],
    ['2', ['control'], second], ['Tab', ['control'], third], ['W', ['control'], second],
    ['1', ['control'], first],
  ]) {
    press(chrome, key, modifiers)
    await until(() => state().activeTabId === active)
  }
  const loads = async () => (await fetch(new URL('/browser-b-loads', url))).json()
  const initial = (await loads()).length
  for (const [key, modifiers] of [
    ['R', ['control']], ['F5', []], ['R', ['control', 'shift']], ['F5', ['shift']],
  ]) {
    const before = (await loads()).length
    press(page, key, modifiers)
    await until(async () => !page.isLoadingMainFrame() && (await loads()).length > before)
  }
  const bypassed = (await loads()).slice(initial).map(header => header?.toLowerCase().includes('no-cache') === true)
  assert.deepEqual(bypassed, [false, false, true, true])
  press(page, 'F12', [])
  await until(() => page.isDevToolsOpened())
  press(chrome, 'F12', [])
  await until(() => !page.isDevToolsOpened())
  const request = page.session.webRequest
  const query = 'Tiếng Việt & Rust + Tauri'
  let target
  request.onBeforeRequest({ urls: ['https://www.google.com/search*'] }, (details, callback) => {
    target = new URL(details.url)
    callback({ cancel: true })
  })
  try {
    await chrome.executeJavaScript(`
      const address = document.getElementById('omnibox');
      address.value = ${JSON.stringify(query)};
      address.form.requestSubmit();
    `)
    await until(() => target)
    assert.equal(target.pathname, '/search')
    assert.deepEqual([...target.searchParams], [['q', query]])
  } finally {
    request.onBeforeRequest(null)
  }
  press(page, 'W')
  await until(() => state().tabs.length === 1 && state().activeTabId === second)
  press(chrome, 'W')
  await until(() => state().tabs.length === 0)
  assert.equal(shell.isDestroyed(), false)
  console.log('Electron Browser shortcuts selected the address, switched tabs, reloaded the active page, and closed tabs without closing the desktop.')
  console.log('Electron Browser submitted a typed Unicode query to Google without sending a live request.')
  console.log('Electron F12 toggled detached Developer tools for the active page.')
}

async function tabMenuFixture(chrome, controller) {
  const shell = BrowserWindow.getAllWindows()[0]
  const state = () => controller.getState()
  const first = state().activeTabId
  let openedMenu
  const popup = Menu.prototype.popup
  Menu.prototype.popup = function () { openedMenu = this }
  const open = async id => {
    openedMenu = undefined
    await chrome.executeJavaScript(`
      document.querySelector('.tab[data-tab-id="${id}"]').dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
    `)
    return until(() => openedMenu?.items)
  }
  const select = (items, label) => {
    const item = items.find(entry => entry.label === label)
    assert.ok(item?.enabled, label)
    item.click(item, shell, {})
  }
  try {
    const single = await open(first)
    assert.deepEqual(single.map(item => item.type === 'separator' ? '' : item.label),
      ['New tab', 'Reload tab', 'Duplicate tab', 'Mute tab', '', 'Close tab', 'Close other tabs', 'Close tabs to the right'])
    assert.equal(single.find(entry => entry.label === 'Close other tabs').enabled, false)
    assert.equal(single.find(entry => entry.label === 'Close tabs to the right').enabled, false)
    await controller.command('open_new_tab', { url })
    const second = state().activeTabId
    select(await open(second), 'New tab')
    await until(() => state().tabs.length === 3)
    const page = await until(() => webContents.getAllWebContents().find(view => view.getURL() === url))
    const before = await (await fetch(new URL('/tab-menu-a-count', url))).json()
    select(await open(second), 'Reload tab')
    await until(async () => !page.isLoadingMainFrame() && await (await fetch(new URL('/tab-menu-a-count', url))).json() > before)
    select(await open(second), 'Mute tab')
    await until(() => page.isAudioMuted())
    select(await open(second), 'Unmute tab')
    await until(() => !page.isAudioMuted())
    select(await open(second), 'Duplicate tab')
    const duplicate = await until(() => state().tabs.length === 4 && state().activeTabId)
    assert.notEqual(duplicate, second)
    await until(async () => (await controller.command('get_page_identity', { tabId: duplicate })).url === url)
    select(await open(second), 'Close tabs to the right')
    await until(() => state().tabs.length === 2 && state().activeTabId === second)
    assert.deepEqual(state().tabs.map(tab => tab.id), [first, second])
    select(await open(second), 'Close other tabs')
    await until(() => state().tabs.length === 1 && state().activeTabId === second)
    select(await open(second), 'Close tab')
    await until(() => state().tabs.length === 0)
    assert.equal(shell.isDestroyed(), false)
  } finally {
    Menu.prototype.popup = popup
  }
  console.log('Electron tab context menu exercised all seven actions and preserved the desktop after closing the final tab.')
}

async function websiteMenuFixture(controller) {
  const shell = BrowserWindow.getAllWindows()[0]
  let openedMenu
  const popup = Menu.prototype.popup
  Menu.prototype.popup = function () { openedMenu = this }
  try {
    await mkdir(join(profile, 'downloads'))
    for (const [kind, destination] of [['link', '/site-menu-result'], ['image', '/fixture-icon-a.png']]) {
      const source = new URL('/site-menu-' + kind, url).href
      await controller.command('open_new_tab', { url: source })
      const page = await until(() => webContents.getAllWebContents().find(view => view.getURL() === source && !view.isLoading()))
      if (kind === 'image') await until(() => page.executeJavaScript('document.images[0].naturalWidth > 0'))
      const before = controller.getState().tabs.length
      openedMenu = undefined
      page.focus()
      for (const type of ['mouseDown', 'mouseUp']) {
        page.sendInputEvent({ type, x: 125, y: 125, button: 'right', clickCount: 1 })
      }
      const items = await until(() => openedMenu?.items)
      const choose = async label => {
        const entry = items.find(item => item.label === label)
        assert.ok(entry?.enabled, label)
        await entry.click(entry, shell, {})
      }
      await choose(`Copy ${kind} address`)
      assert.equal(await clipboard.readText(), new URL(destination, url).href)
      if (kind === 'image') {
        await choose('Save image as...')
        const saved = await until(async () => (await controller.command('browser_downloads')).find(entry => entry.state === 'completed'))
        assert.equal(saved.filename, 'fixture-icon-a.png')
        const expected = Buffer.from(await (await fetch(new URL(destination, url))).arrayBuffer())
        assert.deepEqual(await readFile(saved.path), expected)
      }
      await choose(`Open ${kind} in new tab`)
      await until(async () => controller.getState().tabs.length === before + 1
        && (await controller.command('get_page_identity')).url === new URL(destination, url).href)
    }
    const printable = new URL('/site-menu-print', url).href
    await controller.command('open_new_tab', { url: printable })
    const page = await until(() => webContents.getAllWebContents().find(view => view.getURL() === printable && !view.isLoading()))
    let pdf
    // Keep the reference test off the system printer while checking the menu's source.
    page.print = () => { pdf = page.printToPDF({}) }
    openedMenu = undefined
    page.focus()
    for (const type of ['mouseDown', 'mouseUp']) {
      page.sendInputEvent({ type, x: 125, y: 125, button: 'right', clickCount: 1 })
    }
    const items = await until(() => openedMenu?.items)
    const print = items.find(item => item.label === 'Print...')
    assert.ok(print?.enabled)
    print.click(print, shell, {})
    const output = spawnSync('pdftotext', ['-', '-'], { input: await until(() => pdf), encoding: 'utf8' })
    assert.equal(output.status, 0, output.stderr)
    assert.match(output.stdout.normalize('NFKC'), /Hydra website print fixture/)
    assert.match(output.stdout.normalize('NFKC'), /Printed media styles/)

    const searchSelection = async (path, query, embedded = false) => {
      const selectionPage = new URL(path, url).href
      await controller.command('open_new_tab', { url: selectionPage })
      const selected = await until(() => webContents.getAllWebContents().find(view => view.getURL() === selectionPage && !view.isLoading()))
      let selections = selected.mainFrame
      if (embedded) {
        selections = await until(() => selected.mainFrame.frames.find(frame => frame.url.endsWith('/site-menu-selection-frame')))
        assert.equal(await selected.executeJavaScript("document.querySelector('iframe').contentDocument === null"), true)
      }
      const before = controller.getState()
      openedMenu = undefined
      selected.focus()
      const point = await selections.executeJavaScript(`
        (() => {
          const text = document.querySelector('p');
          const { left, top, height } = text.getBoundingClientRect();
          return { x: Math.round(left + 10), y: Math.round(top + height / 2) };
        })()
      `)
      const click = async button => {
        if (embedded) {
          // Chromium must hit-test the out-of-process iframe's compositor surface.
          for (const type of ['mousePressed', 'mouseReleased']) {
            await selected.debugger.sendCommand('Input.dispatchMouseEvent', { type, ...point, button, clickCount: 1 })
          }
        } else {
          for (const type of ['mouseDown', 'mouseUp']) {
            selected.sendInputEvent({ type, ...point, button, clickCount: 1 })
          }
        }
      }
      const clicked = new URL('/site-menu-context/' + (embedded ? 'frame-selection' : 'selection') + '-click', url)
      const clickCount = async () => Number(await (await fetch(clicked)).text())
      const previousClicks = await clickCount()
      if (embedded) selected.debugger.attach('1.3')
      try {
        await click('left')
        await until(async () => await clickCount() === previousClicks + 1)
        await selections.executeJavaScript("getSelection().selectAllChildren(document.querySelector('p'))")
        await click('right')
      } finally {
        if (embedded) selected.debugger.detach()
      }
      const options = await until(() => openedMenu?.items)
      const search = options.find(item => item.label === `Search Google for "${query}"`)
      assert.ok(search?.enabled, options.map(item => item.label).join(', '))
      const request = selected.session.webRequest
      let target
      request.onBeforeRequest({ urls: ['https://www.google.com/search*'] }, (details, callback) => {
        target = new URL(details.url)
        callback({ cancel: true })
      })
      try {
        await search.click(search, shell, {})
        await until(() => target)
        assert.equal(target.pathname, '/search')
        assert.deepEqual([...target.searchParams], [['q', query]])
        const after = controller.getState()
        assert.equal(after.tabs.length, before.tabs.length + 1)
        assert.notEqual(after.activeTabId, before.activeTabId)
        assert.equal(selected.getURL(), selectionPage)
      } finally {
        request.onBeforeRequest(null)
      }
    }
    await searchSelection('/site-menu-selection', 'Tiếng Việt & Rust + Tauri')
    await searchSelection('/site-menu-selection-container', 'Iframe riêng & Rust', true)

    const sourcePage = new URL('/site-menu-source', url).href
    await controller.command('open_new_tab', { url: sourcePage })
    const content = await until(() => webContents.getAllWebContents().find(view => view.getURL() === sourcePage && !view.isLoading()))
    openedMenu = undefined
    content.focus()
    for (const type of ['mouseDown', 'mouseUp']) {
      content.sendInputEvent({ type, x: 125, y: 125, button: 'right', clickCount: 1 })
    }
    const viewSource = (await until(() => openedMenu?.items)).find(item => item.label === 'View page source')
    assert.ok(viewSource?.enabled)
    let denied
    const rejection = reason => { denied = reason }
    process.on('unhandledRejection', rejection)
    try {
      viewSource.click(viewSource, shell, {})
      const reason = await until(() => denied)
      assert.equal(reason.message, `navigation to view-source:${sourcePage} was blocked by Browser settings`)
    } finally {
      process.off('unhandledRejection', rejection)
    }
    const inspectPage = new URL('/site-menu-inspect', url).href
    await controller.command('open_new_tab', { url: inspectPage })
    const inspect = await until(() => webContents.getAllWebContents().find(view => view.getURL() === inspectPage && !view.isLoading()))
    const inspectElement = inspect.inspectElement.bind(inspect)
    let inspected
    inspect.inspectElement = (x, y) => {
      inspected = [x, y]
      inspectElement(x, y)
    }
    openedMenu = undefined
    inspect.focus()
    for (const type of ['mouseDown', 'mouseUp']) {
      inspect.sendInputEvent({ type, x: 125, y: 125, button: 'right', clickCount: 1 })
    }
    const choice = (await until(() => openedMenu?.items)).find(item => item.label === 'Inspect')
    assert.ok(choice?.enabled)
    choice.click(choice, shell, {})
    await until(() => inspect.isDevToolsOpened())
    assert.deepEqual(inspected, [125, 125])
    inspect.closeDevTools()
    await until(() => !inspect.isDevToolsOpened())
  } finally {
    Menu.prototype.popup = popup
  }
  console.log('Electron website menu copied and saved correctly and sent the selected page to print.')
  console.log('Electron website menu searched Google for selections in the main document and a cross-origin frame.')
  console.log('Electron displayed View page source and blocked its view-source navigation.')
  console.log('Electron Inspect opened Developer tools and passed the clicked element coordinates.')
}

void (async () => {
  const controller = await ready
  controller.setBounds({ x: 0, y: 0, width: 1024, height: 768, visible: true })
  BrowserWindow.getAllWindows()[0].showInactive()
  const chrome = await until(() => webContents.getAllWebContents().find(view => view.getURL().endsWith('/chrome.html')))
  if (phase === 'find') {
    await findFixture(chrome, controller)
  } else if (phase === 'appearance') {
    await appearanceFixture(chrome, controller)
  } else if (phase === 'media-permissions') {
    await mediaPermissionsFixture(controller)
  } else if (phase === 'rollback-sign-in' || phase === 'rollback-account') {
    const matches = title => controller.getState()?.tabs.some(tab => tab.title === title)
    if (phase === 'rollback-sign-in') {
      await controller.command('open_new_tab', { url: new URL('/profile/sign-in', url).href })
      await until(() => matches('Fixture account signed in'))
    }
    await controller.command('open_new_tab', { url: new URL('/profile/account', url).href })
    await until(() => matches('Fixture account signed in / saved'))
    console.log(phase === 'rollback-sign-in' ? 'Electron saved the fixture account' : 'Electron reopened the signed-in fixture account')
  } else if (phase === 'keyboard') {
    await keyboardFixture(chrome, controller)
  } else if (phase === 'tab-menu') {
    await tabMenuFixture(chrome, controller)
  } else if (phase === 'website-menu') {
    await websiteMenuFixture(controller)
  } else if (phase.startsWith('zoom-')) {
    await zoomFixture(chrome, controller)
  } else {
    if (phase === 'seed') {
      await controller.command('open_new_tab', { url })
      await until(() => controller.getState()?.tabs.some(tab => tab.title === 'Electron legacy visit' && tab.favicon.endsWith('/legacy-icon.png')))
      await chrome.executeJavaScript("document.getElementById('bookmark-star').click()")
    }
    const bookmark = await until(() => controller.getState()?.bookmarks.find(entry => entry.url === url))
    assert.equal(bookmark.title, 'Electron legacy visit')
    assert.equal(bookmark.favicon, new URL('/legacy-icon.png', url).href)
    assert.equal(await until(() => chrome.executeJavaScript(`
      document.querySelector('#bookmarks-bar .bookmark-item')?.textContent === 'Electron legacy visit'
        && document.querySelector('#bookmarks-bar img')?.naturalWidth === 16
    `)), true)
  }
  await controller.dispose()
  app.exit(0)
})().catch((error) => { console.error(error); app.exit(1) })
