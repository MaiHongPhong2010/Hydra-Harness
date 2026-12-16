(async (fixture, reopening, audio, tabMenuOnly) => {
  const finish = (outcome, detail = '') =>
    location.replace('/?' + new URLSearchParams({ 'browser-smoke': outcome, detail }))
  const until = async (label, check) => {
    for (let attempt = 0; attempt < 250; attempt++) {
      const result = await check()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const dialog = () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
  const dialogName = node => node?.getAttribute('aria-label') ?? document.getElementById(node?.getAttribute('aria-labelledby'))?.textContent
  const dismissSetup = () => {
    const modal = dialog()
    if (!modal) return true
    const label = dialogName(modal) === 'Internal Testing Notice' ? 'Continue' : 'Close'
    ;[...modal.querySelectorAll('button')].find(node => node.textContent.trim() === label || node.getAttribute('aria-label') === label)?.click()
    return false
  }
  const button = label => document.querySelector('button[aria-label="' + label + '"]:not(:disabled)')
  const click = async label => (await until(label, () => button(label))).click()
  const address = () => document.querySelector('input[aria-label="Browser address"]')
  const bookmark = title => [...document.querySelectorAll('[aria-label="Browser bookmarks"] button')]
    .find(node => node.textContent === title)
  const browserState = () => window.hydraBrowser.request({ kind: 'state' })
  const vectorIcon = button => button?.querySelector('svg') && !button.querySelector('img')
  const savedIcon = async (button, entry) => {
    if (!vectorIcon(button) || !entry?.favicon?.startsWith('data:image/png;base64,')) return
    const image = new Image()
    image.src = entry.favicon
    await image.decode()
    if (image.naturalWidth === 24 && image.naturalHeight === 24) return entry.favicon
  }
  const bookmarkIcon = async title => savedIcon(bookmark(title),
    (await window.hydraBrowser.bookmarks()).find(entry => entry.title === title))
  const tabIcon = async title => savedIcon(byTitle(title),
    (await browserState()).tabs.find(entry => entry.title === title))
  const bookmarkPressed = value => button('Bookmark this page')?.getAttribute('aria-pressed') === String(value)
  const pageZoom = percent => until('Browser page zoom ' + percent, () =>
    button('Reset browser page zoom')?.textContent === percent + '%')
  let keyAttempt = 0
  const browserKey = key => { document.title = `hydra browser smoke key ${key} ${++keyAttempt}` }
  const mediaUrl = fixture.replace('127.0.0.1', 'localhost') + '/media-fixture?tab='
  const byTitle = title => [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
    .find(node => node.title === title)
  const rpc = async (method, payload = {}) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'browser-smoke', method, payload }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' failed in the fixture')
    return result.value
  }
  const destinationControls = async () => {
    document.querySelector('button[aria-haspopup="dialog"]').click()
    const browser = await until('Browser settings navigation', () => {
      const modal = dialog()
      return modal && dialogName(modal) === 'Settings'
        && [...modal.querySelectorAll('button')].find(button => button.textContent.trim() === 'Browser')
    })
    browser.click()
    return until('Browser link destination controls', () => {
      const selects = [...dialog().querySelectorAll('select:not(:disabled)')]
      const named = name => selects.find(select =>
        document.getElementById(select.getAttribute('aria-labelledby'))?.textContent === name)
      const web = named('Web URL and link open destination')
      const local = named('Local URL open destination')
      return web && local && { web, local }
    })
  }
  const setting = (selector, name) => [...dialog().querySelectorAll(selector)].find(control =>
    document.getElementById(control.getAttribute('aria-labelledby')?.split(' ')[0])?.textContent === name && !control.disabled)
  const browserSettings = async () => (await rpc('settings.describe')).namespaces.find(row => row.ns === 'browser-electron').value
  const changeDownloadPolicy = async value => {
    const control = await until('download permission setting', () => setting('select', 'Downloads'))
    control.value = value
    control.dispatchEvent(new Event('change', { bubbles: true }))
    await until('download policy committed', async () => {
      const { browserPermissions } = await browserSettings()
      return !control.disabled && browserPermissions.downloads === value && browserPermissions.browsing === 'block'
        && browserPermissions.uploads === 'ask'
    })
  }
  const downloadDialog = async action => {
    let sent = false
    window.addEventListener('hydra-browser-smoke-dialog', () => { sent = true }, { once: true })
    document.title = `hydra browser smoke download dialog ${action}`
    await until('native download dialog ' + action, () => sent)
  }
  let downloadCount = 0
  const download = async () => {
    document.title = `hydra browser smoke download click ${++downloadCount}`
    await until('download request ' + downloadCount, async () => Number(await (await fetch(fixture + '/attachment-count')).text()) === downloadCount)
  }
  const downloadStatus = message => until(message, async () =>
    (await window.hydraBrowser.request({ kind: 'state' })).downloadStatus === message)
  let uploadClicks = 0
  const uploadClick = () => { document.title = `hydra browser smoke upload click ${++uploadClicks}` }
  let uploadPickers = 0
  const openUploadPicker = async () => {
    uploadClick()
    const count = ++uploadPickers
    await until(`physical upload picker click ${count}`, async () =>
      Number(await (await fetch(fixture + '/upload-picker-count')).text()) === count)
  }
  const uploadStatus = message => until(message, async () =>
    (await window.hydraBrowser.request({ kind: 'state' })).uploadStatus === message)
  const changeUploadPolicy = async value => {
    await destinationControls()
    const control = await until('upload permission setting', () => setting('select', 'Uploads'))
    control.value = value
    control.dispatchEvent(new Event('change', { bubbles: true }))
    await until('upload policy committed', async () => {
      const { browserPermissions } = await browserSettings()
      return !control.disabled && browserPermissions.uploads === value && browserPermissions.browsing === 'block'
        && browserPermissions.downloads === 'allow'
    })
    await until('Browser Settings closed', dismissSetup)
  }
  const submitUpload = async count => {
    await until('website received the selected files', () => byTitle('Ready to upload fixture files'))
    uploadClick()
    await until(`fixture upload ${count}`, async () => Number(await (await fetch(fixture + '/upload-count')).text()) === count)
    await until('website finished the upload', () => byTitle('Uploaded fixture files'))
  }

  const showHistory = async (title = 'Download history') => {
    const manage = await until(title + ' setting', () => setting('button', title))
    manage.click()
    return until(title + ' dialog', () => {
      const modal = dialog()
      return modal && dialogName(modal) === title && modal
    })
  }
  const historyRows = modal => Array.from(modal.querySelectorAll('li'))
  const historyButton = (modal, label) => [...modal.querySelectorAll('button')]
    .find(button => button.textContent.trim() === label && !button.disabled)
  const searchHistory = async (modal, query, label) => {
    const search = modal.querySelector('input[type="search"]')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(search, query)
    search.dispatchEvent(new Event('input', { bubbles: true }))
    return until(label, () => {
      const rows = historyRows(modal)
      return rows.length === 1 && rows[0].textContent.includes(label) && rows[0]
    })
  }
  const confirmationFor = (title, label) => until(label + ' confirmation', () => {
      const modal = dialog()
      return modal && dialogName(modal) === title && modal
  })
  const confirmClear = async (confirmation, label) => {
    if (historyButton(confirmation, label)) throw new Error('clear bypassed acknowledgement')
    confirmation.querySelector('input[type="checkbox"]').click()
    ;(await until('confirm data clear', () => historyButton(confirmation, label))).click()
  }
  const clearHistory = async (history, title, label, empty) => {
    ;(await until(label, () => historyButton(history, label))).click()
    await confirmClear(await confirmationFor(label, label), label)
    await until('empty ' + title, () => dialog() === history && history.textContent.includes(empty))
  }
  const clearData = async (scope, choice, cancel = false) => {
    await destinationControls()
    const select = await until('clear data scope', () => setting('select', 'Data to clear'))
    select.value = scope
    select.dispatchEvent(new Event('change', { bubbles: true }))
    ;(await until('clear browsing data', () => setting('button', 'Browsing data'))).click()
    const confirmation = await confirmationFor('Clear browsing data?', 'Clear browsing data')
    if (!confirmation.textContent.includes(choice)) throw new Error('confirmation selected the wrong Browser data scope')
    if (cancel) historyButton(confirmation, 'Cancel').click()
    else await confirmClear(confirmation, 'Clear browsing data')
    await until('clear data confirmation closed', () => dialogName(dialog()) === 'Settings')
    await until('Browser Settings closed', dismissSetup)
  }
  let linkIndex = 0
  const clickLink = url => {
    const link = document.createElement('a')
    link.href = url
    link.target = '_blank'
    link.rel = 'noopener noreferrer'
    link.textContent = 'Browser link fixture'
    link.style.cssText = `position: fixed; z-index: 10000; left: ${280 + 20 * linkIndex++}px; top: 170px; padding: 15px; background: white; color: black`
    document.body.append(link)
    const { left, top, width, height } = link.getBoundingClientRect()
    return new Promise(resolve => {
      link.addEventListener('click', event => {
        setTimeout(() => { link.remove(); resolve(event.isTrusted) }, 0)
      }, { once: true })
      document.title = `hydra browser smoke link ${Math.round(left + width / 2)},${Math.round(top + height / 2)}`
    })
  }
  const physicalClick = async count => {
    await window.hydraBrowser.request({ kind: 'state' })
    document.title = 'hydra browser smoke click'
    await until('physical click in the native page', async () =>
      Number(await (await fetch(fixture + '/clicked')).text()) === count)
  }
  const navigate = async (url, title) => {
    const field = await until('browser address', () => address() && !address().disabled && address())
    field.focus()
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, url)
    field.dispatchEvent(new Event('input', { bubbles: true }))
    await click('Open browser address')
    if (title) await until(title, () => byTitle(title)?.getAttribute('aria-pressed') === 'true' && address().value === url)
  }
  const verifyFailedNavigation = async () => {
    const url = fixture + '/navigation-recovery'
    const message = 'Page could not load. Reload to try again.'
    const alert = () => [...document.querySelectorAll('[role="alert"]')].some(node => node.textContent === message)
    const visits = async () => (await window.hydraBrowser.visits()).filter(entry => entry.url === url)
    await navigate(url)
    await until('native Browser reported a connection failure', () => alert() && address()?.value === url)
    if ((await visits()).length !== 0 || button('Bookmark this page')) {
      throw new Error('the Browser treated its local error document as a visited page')
    }
    await fetch(fixture + '/navigation-ready', { method: 'POST' })
    await click('Reload browser page')
    await until('Reload opened the recovered website', () =>
      byTitle('Website recovered')?.getAttribute('aria-pressed') === 'true' && address()?.value === url && !alert())
    await until('successful retry recorded the website visit', async () => (await visits()).length === 1)
  }
  const verifyTabMenu = async () => {
    const owner = location.href
    const tabMenu = () => document.querySelector('[role="menu"]:has(button[role="menuitem"])')
    const menuItem = label => [...tabMenu()?.querySelectorAll('[role="menuitem"]') ?? []]
      .find(item => item.firstElementChild.textContent === label)
    const pointerMenu = async (target, right) => {
      const input = right ? 'contextmenu' : 'click'
      let trusted = false
      target.addEventListener(input, event => { trusted = event.isTrusted }, { once: true })
      const { left, top, width, height } = target.getBoundingClientRect()
      document.title = `hydra browser smoke ${right ? 'tab-context' : 'link'} ${Math.round(left + width / 2)},${Math.round(top + height / 2)}`
      await until('physical ' + input, () => trusted)
    }
    const chooseTabMenu = async (title, label, { check, key } = {}) => {
      await pointerMenu(byTitle(title), true)
      const item = await until(label + ' menu item', () => {
        const item = menuItem(label)
        return item && !item.disabled && tabMenu().contains(document.activeElement) && item
      })
      if (check) await check()
      if (key) {
        await window.hydraBrowser.request({ kind: 'state' })
        browserKey(key)
      } else {
        await pointerMenu(item, false)
      }
      await until('tab menu closed', () => !tabMenu())
    }
    const browserStatus = () => window.hydraBrowser.request({ kind: 'state' })
    const menuPageA = fixture + '/tab-menu-a'
    const menuPageB = fixture + '/tab-menu-b'
    window.dispatchEvent(new Event('hydra:open-native-browser'))
    await navigate(menuPageA, 'Tab menu fixture A')
    const firstButton = byTitle('Tab menu fixture A')
    await pointerMenu(firstButton, false)
    browserKey('tab-menu-key')
    await until('Shift+F10 opened and focused the tab menu', () => tabMenu()?.contains(document.activeElement))
    browserKey('tab-menu-escape')
    await until('Escape restored focus to the tab', () => !tabMenu() && document.activeElement === firstButton)
    const originalTab = (await browserStatus()).active
    await chooseTabMenu('Tab menu fixture A', 'New tab', {
      check() {
        if (!menuItem('Close other tabs')?.disabled || !menuItem('Close tabs to the right')?.disabled) {
          throw new Error('single tab menu enabled a bulk close')
        }
      },
    })
    await until('new tab from context menu became active', () => byTitle('New tab')?.getAttribute('aria-pressed') === 'true')
    await navigate(menuPageB, 'Tab menu fixture B')
    const secondTab = (await browserStatus()).active
    const originalDocument = (await browserStatus()).tabs.find(tab => tab.id === originalTab).document
    await chooseTabMenu('Tab menu fixture A', 'Reload tab')
    await until('reloaded the background tab', async () => {
      const status = await browserStatus()
      return status.active === secondTab
        && status.tabs.some(tab => tab.id === originalTab && !tab.loading && tab.document > originalDocument)
    })
    await chooseTabMenu('Tab menu fixture A', 'Mute tab')
    await until('menu muted only the background tab', async () => {
      const status = await browserStatus()
      return status.active === secondTab && status.tabs.filter(tab => tab.muted).map(tab => tab.id).join() === String(originalTab)
    })
    await chooseTabMenu('Tab menu fixture A', 'Unmute tab')
    await until('menu unmuted the background tab', async () => (await browserStatus()).tabs.every(tab => !tab.muted))
    await chooseTabMenu('Tab menu fixture A', 'Duplicate tab')
    await until('duplicate opened the source URL in a new tab', async () => {
      const status = await browserStatus()
      return status.tabs.length === 3 && status.tabs.at(-1).id === status.active
        && status.active !== originalTab && status.tabs.at(-1).url === menuPageA
        && !status.tabs.at(-1).loading && !status.tabs.at(-1).canGoBack
    })
    await chooseTabMenu('Tab menu fixture B', 'Close tabs to the right')
    await until('close-right preserved the first two tab IDs', async () => {
      const status = await browserStatus()
      return status.active === secondTab && status.tabs.map(tab => tab.id).join() === [originalTab, secondTab].join()
    })
    await chooseTabMenu('Tab menu fixture A', 'Close other tabs')
    await until('close-others kept the clicked tab', async () => {
      const status = await browserStatus()
      return status.active === originalTab && status.tabs.length === 1
    })
    await chooseTabMenu('Tab menu fixture A', 'Close tab', { key: 'close-tab-key' })
    await until('context menu closed the final tab', () => address() === null && location.href === owner)
  }
  const verifyWebsiteMenu = async () => {
    const browserStatus = () => window.hydraBrowser.request({ kind: 'state' })
    let menuClicks = 0
    const chooseWebsiteItem = action => { document.title = `hydra browser smoke website item ${action} ${++menuClicks}` }
    const pasteAddress = async expected => {
      browserKey('address-key')
      await until('address selected, ready to paste', () => {
        const field = address()
        return document.hasFocus() && document.activeElement === field
          && field.selectionStart === 0 && field.selectionEnd === field.value.length
      })
      browserKey('paste-address-key')
      await until('clipboard contained the website address', () => address()?.value === fixture + expected)
    }
    window.dispatchEvent(new Event('hydra:open-native-browser'))
    for (const [kind, destination] of [['link', '/site-menu-result'], ['image', '/fixture-icon-a.png']]) {
      await navigate(fixture + '/site-menu-' + kind, 'Website menu ' + kind)
      const source = (await browserStatus()).active
      document.title = 'hydra browser smoke website context'
      await until('trusted website ' + kind + ' menu click', async () =>
        await (await fetch(fixture + '/site-menu-context/' + kind)).text() === '1')
      browserKey('website-menu-select')
      await until(kind + ' opened in an owned tab', async () => {
        const state = await browserStatus()
        const active = state.tabs.find(tab => tab.id === state.active)
        return state.tabs.length === 2 && state.tabs.some(tab => tab.id === source)
          && active?.url === fixture + destination && !active.loading
      })
      browserKey('close-tab-key')
      await until('website context source remained open', async () => {
        const state = await browserStatus()
        return state.tabs.length === 1 && state.active === source && address()?.value === fixture + '/site-menu-' + kind
      })
      chooseWebsiteItem('copy-' + kind)
      await until('second website context gesture', async () =>
        await (await fetch(fixture + '/site-menu-context/' + kind)).text() === '2')
      await pasteAddress(destination)
    }
    chooseWebsiteItem('save-image')
    await downloadStatus('Downloads are blocked in Browser settings')
    await destinationControls()
    await changeDownloadPolicy('allow')
    await until('Browser Settings closed', dismissSetup)
    chooseWebsiteItem('save-image')
    await until('save-image context opened after changing policy', async () =>
      await (await fetch(fixture + '/site-menu-context/image')).text() === '4')
    await downloadDialog('save')
    await downloadStatus('Saved fixture-icon-a.png')
    const imageDownloads = await window.hydraBrowser.downloads()
    if (imageDownloads.length !== 2 || imageDownloads.filter(entry => entry.state === 'completed').length !== 1) {
      throw new Error('website menu did not record both image download decisions')
    }
    await navigate(fixture + '/site-menu-popup', 'Website menu popup')
    document.title = 'hydra browser smoke click'
    await until('user target blank link opened a new tab', async () => {
      const state = await browserStatus()
      return state.tabs.length === 2 && state.tabs.some(tab => tab.id === state.active
        && tab.url === fixture + '/site-menu-result' && !tab.loading)
    })
    await until('new pages did not receive their source as opener', async () =>
      await (await fetch(fixture + '/site-menu-without-opener')).text() === '2')
    await navigate(fixture + '/site-menu-print', 'Website print fixture')
    const printStatus = async () => await (await fetch(fixture + '/site-menu-print-output')).text()
    for (const [gesture, response] of [[1, 'cancel'], [2, 'confirm']]) {
      chooseWebsiteItem('print')
      await until('native print menu gesture', async () =>
        await (await fetch(fixture + '/site-menu-context/print')).text() === String(gesture))
      let closed = false
      window.addEventListener('hydra-browser-smoke-print-closed', () => { closed = true }, { once: true })
      document.title = 'hydra browser smoke print dialog ' + response
      await until('GTK print dialog ' + response, () => closed)
      if (response === 'cancel' && await printStatus() !== '0') throw new Error('cancelled print wrote a file')
    }
    await until('Print to File made a PDF', async () => await printStatus() === '1')
    const menuCount = async action => Number(await (await fetch(fixture + '/site-menu-context/' + action)).text())
    const verifySelectionSearch = async (selectionPage, title, scope, query, keyboard = false) => {
      await navigate(selectionPage, title)
      await until('selection handler is confined to its script world', async () => await menuCount(scope + '-private') === 1)
      const beforeSearch = await browserStatus()
      document.title = 'hydra browser smoke click'
      await until('website selection page focused by pointer', async () => await menuCount(scope + '-click') === 1)
      browserKey('select-text-key')
      await until('website text selected', async () => await menuCount(scope + '-ready') === 1)
      let searchReady = false
      let searchAddress
      window.addEventListener('hydra-browser-smoke-search-ready', () => { searchReady = true }, { once: true })
      window.addEventListener('hydra-browser-smoke-search', event => { searchAddress = event.detail }, { once: true })
      document.title = 'hydra browser smoke capture new tab search'
      await until('new tab navigation capture ready', () => searchReady)
      chooseWebsiteItem(keyboard ? 'search-selection-keyboard' : 'search-selection')
      const target = new URL(await until('selected text reached the new native tab', () => searchAddress))
      if (target.origin !== 'https://www.google.com' || target.pathname !== '/search'
        || JSON.stringify([...target.searchParams]) !== JSON.stringify([['q', query]])) {
        throw new Error('website menu changed the selected text')
      }
      await until('selection search preserved its source and selected the result tab', async () => {
        const state = await browserStatus()
        return state.tabs.length === beforeSearch.tabs.length + 1 && state.active !== beforeSearch.active
          && state.tabs.some(tab => tab.id === beforeSearch.active && tab.url === selectionPage)
      })
    }
    await verifySelectionSearch(fixture + '/site-menu-selection', 'Website selection fixture',
      'selection', 'Tiếng Việt & Rust + Tauri')
    await verifySelectionSearch(fixture + '/site-menu-selection-container', 'Website cross-origin selection fixture',
      'frame-selection', 'Iframe riêng & Rust')
    await verifySelectionSearch(fixture + '/site-menu-selection-container-keyboard', 'Website cross-origin selection keyboard fixture',
      'frame-selection-keyboard', 'Iframe riêng & Rust', true)
    if (await menuCount('frame-selection-cross-origin') !== 2 || await menuCount('frame-selection-same-origin')
      || await menuCount('selection-exposed') || await menuCount('frame-selection-exposed')
      || await menuCount('frame-selection-keyboard-exposed')) {
      throw new Error('the cross-origin fixture or its script world lost isolation')
    }

    const sourcePage = fixture + '/site-menu-source'
    const sourceAddress = 'view-source:' + sourcePage
    await navigate(sourcePage, 'Website source fixture')
    await until('script ran on the original page', async () => await menuCount('source-script') === 1)
    const beforeSource = await browserStatus()
    chooseWebsiteItem('view-page-source')
    const activeSource = async () => {
      const state = await browserStatus()
      return state.tabs.find(tab => tab.id === state.active && tab.url === sourceAddress && !tab.loading)
    }
    const viewed = await until('source opened in a new active tab', async () => {
      const tab = await activeSource()
      const state = await browserStatus()
      return tab && tab.title === 'Page source' && state.tabs.length === beforeSource.tabs.length + 1
        && state.tabs.some(tab => tab.id === beforeSource.active && tab.url === sourcePage) && tab
    })
    const retainsText = async tab => {
      const query = 'Hydra source comment café'
      await window.hydraBrowser.request({ kind: 'find', tab, query })
      await until('raw source comment with its original encoding', async () =>
        (await browserStatus()).tabs.find(page => page.id === tab)?.find?.count === 1)
    }
    await retainsText(viewed.id)
    await window.hydraBrowser.request({ kind: 'duplicate', tab: viewed.id })
    const copy = await until('source tab duplicated', async () => {
      const tab = await activeSource()
      return tab && tab.id !== viewed.id && tab
    })
    await retainsText(copy.id)
    const sourceCloseButtons = () => [...document.querySelectorAll('button[aria-label="Close browser tab Page source"]')]
    const closeCopy = await until('source duplicate visible in the tab strip', () => {
      const buttons = sourceCloseButtons()
      return buttons.length === 2 && buttons[1]
    })
    closeCopy.click()
    await until('source duplicate closed in the tab strip', () => sourceCloseButtons().length === 1)
    await click('Reload browser page')
    await until('source tab reloaded', async () => {
      const tab = await activeSource()
      return tab?.id === viewed.id && tab.document !== viewed.document
    })
    await retainsText(viewed.id)
    await navigate(fixture + '/site-menu-source-after', 'Website after source')
    await until('a normal page in the same tab could not fetch the source', async () =>
      await menuCount('source-private') === 1)
    await click('Browser back')
    await until('Back restored page source', async () => (await activeSource())?.id === viewed.id)
    await retainsText(viewed.id)
    if (await menuCount('source-visible') || await menuCount('source-script') !== 1
      || await (await fetch(fixture + '/site-menu-source-count')).text() !== '1') {
      throw new Error('viewing source reran the page or fetched its response again')
    }
  }
  const verifyInspector = async () => {
    const browserStatus = () => window.hydraBrowser.request({ kind: 'state' })
    const menuCount = async action => Number(await (await fetch(fixture + '/site-menu-context/' + action)).text())
    window.dispatchEvent(new Event('hydra:open-native-browser'))
    const inspectPage = fixture + '/site-menu-inspect'
    await navigate(inspectPage, 'Website inspector fixture')
    const inspectTab = (await browserStatus()).active
    let ready = false
    window.addEventListener('hydra-browser-smoke-inspector-ready', () => { ready = true }, { once: true })
    document.title = 'hydra browser smoke watch inspector'
    await until('native Inspector observation ready', () => ready)
    const assertInspector = async (mode, action, trigger) => {
      let state
      window.addEventListener('hydra-browser-smoke-inspector', event => { state = event.detail }, { once: true })
      await trigger()
      const { tools, windows, shellEnabled } = await until(action, () => state)
      const [tool] = tools
      const expected = mode === 'open'
        ? windows === 1 && tools.length === 1 && tool.tab === inspectTab && tool.uri === inspectPage && tool.detached && tool.owned
        : windows === 0 && tools.length === 0
      if (!expected || shellEnabled !== false) throw new Error(action + ': ' + JSON.stringify(state))
    }
    document.title = 'hydra browser smoke inspector focus'
    await until('physical browser page focus for F12', async () => await menuCount('inspector-focus') === 1)
    await assertInspector('open', 'F12 opened Developer tools for the active page', () => browserKey('inspector-key'))
    await assertInspector('closed', 'F12 closed the detached Inspector', () => browserKey('inspector-close-key'))
    browserKey('address-key')
    await until('Browser address focused for Inspector shortcut', () => document.hasFocus() && document.activeElement === address())
    await assertInspector('open', 'F12 from the address reopened the Inspector', () => browserKey('inspector-key'))
    await assertInspector('closed', 'F12 closed the Inspector a second time', () => browserKey('inspector-close-key'))
    await assertInspector('open', 'Inspect Element opened tools for the active tab', () => {
      document.title = 'hydra browser smoke website item inspect 1'
    })
    await assertInspector('closed', 'closing the tab closed its Inspector', () => click('Close browser tab Website inspector fixture'))
    await until('Browser closed with its final tab', () => address() === null)
  }
  try {
    if (!reopening) {
      await until('provider setup on the fresh profile', () => {
        const modal = dialog()
        if (modal && dialogName(modal) === 'Settings') return true
        dismissSetup()
        return false
      })
    }
    await until('desktop renderer', () => dismissSetup() && button('Toggle right panel'))
    if (tabMenuOnly) {
      await verifyInspector()
      await verifyTabMenu()
      await verifyWebsiteMenu()
      await verifyFailedNavigation()
      finish('ok')
      return
    }
    if (reopening) {
      browserKey('new-tab-key')
      await navigate(fixture + '/restore', 'Browser fixture cookie restored')
      await navigate(fixture + '/profile/account', 'Fixture account signed out / empty')
      const probe = (phase, title) => navigate(fixture + '/data-probe?engine=rust&phase=' + phase, 'Data ' + title)
      await probe('seed', 'cookie/saved/1')
      await probe('cached', 'cookie/saved/1')
      await clearData('site-data', 'Site data only', true)
      await probe('cancelled', 'cookie/saved/1')
      // WebKit defers initial HTTP cache writes and can miss writes still queued at clear time.
      await new Promise(resolve => setTimeout(resolve, 1500))
      await clearData('cache', 'Cached files only')
      await probe('after-cache', 'cookie/saved/2')
      await clearData('site-data', 'Site data only')
      await probe('after-site-data', 'signed-out/empty/2')
      const { web, local } = await destinationControls()
      if (web.value !== 'system' || local.value !== 'hydra') throw new Error('Browser link destinations did not survive restart')
      const saved = await browserSettings()
      if (!saved.downloadDirectory.endsWith('/automatic downloads') || saved.askWhereToSave !== false
        || saved.browserPermissions?.downloads !== 'allow' || saved.browserPermissions.uploads !== 'allow') {
        throw new Error('Browser transfer preferences did not survive restart')
      }
      const visits = await showHistory('Browsing history')
      const persisted = await window.hydraBrowser.visits()
      if (!['/legacy-visit', '/visit-spa', '/visit-spa#detail'].every(path => persisted.some(entry => entry.url === fixture + path))
        || persisted.some(entry => entry.url === fixture + '/visit-remove')) {
        throw new Error('browsing history or removal did not survive restart')
      }
      await searchHistory(visits, '/visit-spa#detail', 'Browser SPA detail')
      await clearHistory(visits, 'Browsing history', 'Clear saved browsing history', 'No browsing history matches')
      if ((await window.hydraBrowser.visits()).length !== 0) throw new Error('history clear left saved visits')
      dismissSetup()
      await until('Browsing history closed', () => dialogName(dialog()) === 'Settings')
      const history = await showHistory()
      const kept = await until('five persisted download history entries', () => {
        const rows = historyRows(history)
        return rows.length === 5 && rows
      })
      if (kept.filter(row => row.textContent.includes('cancelled')).length !== 3
        || kept.filter(row => row.textContent.includes('completed')).length !== 2
        || !kept.some(row => row.textContent.includes('legacy report.txt'))
        || kept.some(row => row.textContent.includes('/automatic downloads/'))) {
        throw new Error('download results or history removal did not survive restart')
      }
      await clearHistory(history, 'Download history', 'Clear download history', 'No downloads match')
      await until('Browser Settings closed', dismissSetup)
      await probe('seed-all', 'cookie/saved/2')
      await navigate(fixture + '/legacy-attachment')
      await downloadStatus('Saved legacy report.txt')
      if (!(await window.hydraBrowser.downloads()).length || !(await window.hydraBrowser.visits()).length) {
        throw new Error('all-data clear was not exercised with both histories')
      }
      await new Promise(resolve => setTimeout(resolve, 1500))
      await clearData('all', 'All saved browsing data')
      if ((await window.hydraBrowser.downloads()).length || (await window.hydraBrowser.visits()).length) {
        throw new Error('all-data clear left saved history')
      }
      await probe('after-all', 'signed-out/empty/3')
      await navigate(mediaUrl + 'first', 'Media first')
      await pageZoom(120)
      const importedIcon = await until('imported bookmark kept its icon through restart and clear-all', () =>
        bookmarkIcon('Electron legacy visit'))
      await until('new bookmark kept its icon through restart and clear-all', async () => {
        const saved = await bookmarkIcon('Browser fixture A')
        return saved && saved !== importedIcon
      })
      const tabCount = (await window.hydraBrowser.request({ kind: 'state' })).tabs.length
      bookmark('Electron legacy visit').click()
      await until('opened bookmark in the active tab', () => address()?.value === fixture + '/legacy-visit'
        && byTitle('Electron legacy visit')?.getAttribute('aria-pressed') === 'true' && bookmarkPressed(true))
      if ((await window.hydraBrowser.request({ kind: 'state' })).tabs.length !== tabCount) throw new Error('bookmark opened a new tab')
      await click('Remove bookmark Electron legacy visit')
      bookmark('Browser fixture A').dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }))
      await until('removed both bookmarks', () => !bookmark('Electron legacy visit') && !bookmark('Browser fixture A'))
      await navigate(fixture + '/capture-requests', 'Capture fixture ready')
      document.title = 'hydra browser smoke click'
      await until('both mock capture requests denied', () =>
        byTitle('Capture NotAllowedError / NotAllowedError')?.getAttribute('aria-pressed') === 'true')
      await clearData('history', 'Saved browsing history only')
      finish('ok')
      return
    }
    const owner = location.href
    if (!document.querySelector('[aria-label="Right panel"]').hidden) throw new Error('fixture started with an open right panel')
    for (const target of ['https://example.test/web-link', fixture + '/external-local']) {
      if (!await clickLink(target)) throw new Error('saved system destination did not receive a physical click')
      await window.hydraBrowser.request({ kind: 'state' })
    }
    if (!document.querySelector('[aria-label="Right panel"]').hidden) throw new Error('system destination opened the embedded panel')
    const { web, local } = await destinationControls()
    if (web.value !== 'system' || local.value !== 'system') throw new Error('saved legacy destinations did not reach Settings')
    local.value = 'hydra'
    local.dispatchEvent(new Event('change', { bubbles: true }))
    await until('loopback destination saved', async () => {
      const { namespaces } = await rpc('settings.describe')
      const browser = namespaces.find(row => row.ns === 'browser-electron')
      return browser?.value.localDestination === 'hydra' && browser.value.webDestination === 'system'
        && browser.user?.askWhereToSave === true && !local.disabled
    })
    await until('Browser Settings closed', dismissSetup)
    if (!await clickLink(fixture + '/a')) throw new Error('chat link did not receive a physical click')
    await until('chat link opened the Browser panel', () => byTitle('Browser fixture A')?.getAttribute('aria-pressed') === 'true' && address()?.value === fixture + '/a')
    if (location.href !== owner || (await window.hydraBrowser.request({ kind: 'state' })).tabs.length !== 1) {
      throw new Error('chat link changed the app URL or opened an extra blank tab')
    }
    await until('first-run dialogs closed', dismissSetup)
    const importedIcon = await until('imported bookmark has a saved icon before opening its page', () =>
      bookmarkIcon('Electron legacy visit'))
    const iconRequest = await (await fetch(fixture + '/legacy-icon-request')).json()
    if (iconRequest.length !== 1 || !iconRequest[0]) throw new Error('imported bookmark icon request was repeated or sent credentials')
    const firstIcon = await until('first tab has a local PNG icon', () => tabIcon('Browser fixture A'))
    await click('Bookmark this page')
    await until('bookmark toggle saved this page', () => bookmarkPressed(true) && bookmark('Browser fixture A'))
    await click('Bookmark this page')
    await until('bookmark toggle removed this page', () => bookmarkPressed(false) && !bookmark('Browser fixture A'))
    const bookmarkShortcut = async index => {
      // Let the bookmark effect replace its shortcut listener after the toolbar repaints.
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      document.title = 'hydra browser smoke bookmark shortcut ' + index
    }
    await bookmarkShortcut(1)
    await until('Ctrl+D saved this page', () => bookmarkPressed(true) && bookmark('Browser fixture A'))
    await bookmarkShortcut(2)
    await until('Ctrl+D removed this page', () => bookmarkPressed(false) && !bookmark('Browser fixture A'))
    await click('Bookmark this page')
    await until('bookmark kept the tab icon', async () => bookmarkPressed(true) && await bookmarkIcon('Browser fixture A') === firstIcon)
    await physicalClick(1)
    browserKey('address-key')
    await until('Ctrl+L moved focus from the website to the selected address', () => {
      const field = address()
      return document.hasFocus() && document.activeElement === field && field.selectionStart === 0 && field.selectionEnd === field.value.length
    })
    document.querySelector('button[aria-haspopup="dialog"]').click()
    await until('Settings dialog', () => dialog() && dialogName(dialog()) === 'Settings')
    await window.hydraBrowser.request({ kind: 'state' })
    let hidden = false
    window.addEventListener('hydra-browser-smoke-hidden', () => { hidden = true }, { once: true })
    document.title = 'hydra browser smoke hidden'
    await until('native page hidden behind Settings', () => hidden)
    const appearance = label => [...dialog()?.querySelectorAll('button') ?? []]
      .find(node => !node.disabled && node.textContent.trim() === label)
    const system = matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
    const palette = {}
    const pageDocument = (await window.hydraBrowser.request({ kind: 'state' })).tabs[0].document
    for (const label of ['Dark', 'Light', 'System']) {
      if (!dialog()) document.querySelector('button[aria-haspopup="dialog"]').click()
      ;(await until('General settings', () => appearance('General'))).click()
      ;(await until(label + ' appearance', () => appearance(label))).click()
      const expected = label === 'System' ? system : label.toLowerCase()
      await until(label + ' Browser appearance', () => {
        const panel = document.querySelector('[data-desktop-panel="browser"]')
        const tabs = panel.querySelector('[aria-label="Browser tabs"]')
        const tab = byTitle('Browser fixture A')
        const header = getComputedStyle(panel.querySelector('header')).backgroundColor
        if (appearance(label)?.getAttribute('aria-pressed') !== 'true' || !tabs || !tab || !address()) return false
        if ([tabs, address()].some(node => getComputedStyle(node).colorScheme !== expected)
          || getComputedStyle(tabs).backgroundColor !== header
          || getComputedStyle(address().form).backgroundColor !== header) return false
        const fieldColor = getComputedStyle(address()).backgroundColor
        if (address().getAnimations().length !== 0) return false
        palette[label] = [header, getComputedStyle(tab.parentElement).backgroundColor, fieldColor]
        return true
      })
      await until('Settings closed', dismissSetup)
    }
    if (palette.Dark.some((color, index) => color === palette.Light[index])
      || palette.System.some((color, index) => color !== palette[system === 'dark' ? 'Dark' : 'Light'][index])) {
      throw new Error('Browser controls did not apply the selected palette ' + JSON.stringify({ system, palette }))
    }
    if ((await window.hydraBrowser.request({ kind: 'state' })).tabs[0].document !== pageDocument) {
      throw new Error('changing Appearance reloaded the open website')
    }
    await physicalClick(2)
    const findUrl = fixture + '/find-fixture?engine=rust'
    await navigate(findUrl, 'Find fixture')
    document.title = 'hydra browser smoke find shortcut'
    const find = await until('Ctrl+F focused the find input', () => {
      const input = document.querySelector('input[aria-label="Find in page"]')
      return input === document.activeElement && input
    })
    const fillFind = value => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(find, value)
      find.dispatchEvent(new Event('input', { bubbles: true }))
    }
    const findStatus = value => until('find result ' + value, () =>
      document.querySelector('[aria-label="Find results"]')?.textContent === value)
    const findPosition = position => until('visible match ' + position, async () =>
      await (await fetch(fixture + '/find-position?engine=rust')).text() === String(position))
    fillFind('  FIND NEEDLE  ')
    await findStatus('1/3')
    await click('Next match')
    await findStatus('2/3')
    await findPosition(2)
    find.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', shiftKey: true, bubbles: true, cancelable: true }))
    await findStatus('1/3')
    await findPosition(1)
    await click('Previous match')
    await findStatus('3/3')
    await findPosition(3)
    find.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    await findStatus('1/3')
    await findPosition(1)
    button('Next match').click()
    button('Next match').click()
    await findStatus('3/3')
    await findPosition(3)
    fillFind('no matching text')
    await findStatus('0/0')
    fillFind('FIND NEEDLE')
    await findStatus('1/3')
    const beforeFindReload = (await window.hydraBrowser.request({ kind: 'state' })).tabs[0].document
    await click('Reload browser page')
    await until('find document changed on reload', async () =>
      (await window.hydraBrowser.request({ kind: 'state' })).tabs[0].document !== beforeFindReload)
    await findStatus('1/3')
    await click('New browser tab')
    await until('blank tab for find isolation', () => byTitle('New tab')?.getAttribute('aria-pressed') === 'true')
    await navigate(findUrl + '&alternate=1', 'Find alternate')
    await findStatus('1/1')
    await click('Close browser tab Find alternate')
    await findStatus('1/3')
    await findPosition(1)
    find.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
    await until('Escape closed find and cleared the tab search', async () => {
      const state = await window.hydraBrowser.request({ kind: 'state' })
      return !document.querySelector('input[aria-label="Find in page"]') && state.tabs.every(tab => tab.find === null)
    })
    await navigate(mediaUrl + 'first' + (audio ? '&audio=1' : ''), 'Media first')
    await pageZoom(110)
    const shellWidth = window.innerWidth
    const mediaNumber = async path => Number(await (await fetch(fixture + path)).text())
    const initialWidth = await until('native page viewport', () => mediaNumber('/media-width'))
    await click('Zoom in browser page')
    await pageZoom(120)
    await until('page content actually enlarged', async () => await mediaNumber('/media-width') < initialWidth)
    if (window.innerWidth !== shellWidth) throw new Error('page zoom affected the shell')
    document.title = 'hydra browser smoke click'
    await until('physical click focused the page', async () => await mediaNumber('/media-click') === 1)
    const key = action => { document.title = 'hydra browser smoke media ' + action }
    const focusShellControl = async control => {
      let clicked = false
      control.addEventListener('click', event => { clicked = event.isTrusted }, { once: true })
      const { left, top, width, height } = control.getBoundingClientRect()
      document.title = `hydra browser smoke link ${Math.round(left + width / 2)},${Math.round(top + height / 2)}`
      await until('native click focused a shell control', () => clicked && document.activeElement === control)
      await browserState()
    }
    const verifyAudio = async stage => {
      if (!audio) return
      key(stage)
      await until(stage + ' reached the monitor', async () => await mediaNumber('/media-check?stage=' + stage) === 1)
    }
    key('zoom-in')
    await pageZoom(130)
    await focusShellControl(address())
    key('zoom-out')
    await pageZoom(120)
    key('zoom-reset')
    await pageZoom(100)
    await click('Zoom in browser page')
    await pageZoom(110)
    await click('Zoom in browser page')
    await pageZoom(120)
    const shellFocus = document.createElement('button')
    shellFocus.textContent = 'Focus the chat window'
    shellFocus.style.cssText = 'position:fixed;z-index:10000;left:250px;top:180px'
    document.body.append(shellFocus)
    await focusShellControl(shellFocus)
    key('window-in')
    await until('window enlarged outside Browser controls', () => window.innerWidth < shellWidth)
    await pageZoom(120)
    key('window-reset')
    await until('window zoom reset', () => window.innerWidth === shellWidth)
    shellFocus.remove()
    await click('New browser tab')
    await until('blank tab for media test', () => byTitle('New tab')?.getAttribute('aria-pressed') === 'true')
    await navigate(mediaUrl + 'second', 'Media second')
    await pageZoom(120)
    await click('Reset browser page zoom')
    await until('same-host tabs reset together', async () => (await browserState()).tabs.every(tab => tab.zoomPercent === 100))
    await click('Zoom in browser page')
    await pageZoom(110)
    await click('Zoom in browser page')
    await pageZoom(120)
    const muteState = async muted => {
      const { tabs } = await browserState()
      return tabs.find(tab => tab.title === 'Media first')?.muted === muted
        && tabs.find(tab => tab.title === 'Media second')?.muted === false
    }
    if (audio) await until('Browser indicated audible playback', () => button('Mute browser tab Media first')?.hasAttribute('data-audible'))
    await verifyAudio('audio-play')
    await click('Mute browser tab Media first')
    await until('only the background tab was muted', () => muteState(true))
    await verifyAudio('audio-mute')
    await click('Unmute browser tab Media first')
    await until('background tab was unmuted', () => muteState(false))
    await verifyAudio('audio-unmute')
    await click('Close browser tab Media second')
    await until('first media tab selected after close', () => byTitle('Media first')?.getAttribute('aria-pressed') === 'true')
    await navigate(fixture + '/edit-fixture', 'Browser edit fixture')
    const shellField = document.createElement('input')
    shellField.value = 'Keep shell text'
    shellField.style.cssText = 'position:fixed;z-index:10000;left:250px;top:180px'
    document.body.append(shellField)
    await focusShellControl(shellField)
    shellField.select()
    document.title = 'hydra browser smoke click'
    await until('native page owns the selected text', async () => await mediaNumber('/edit-focus') === 1)
    document.title = 'hydra browser smoke edit delete'
    await until('Edit deleted the Browser selection', async () => await mediaNumber('/edit-delete') === 1)
    if (shellField.value !== 'Keep shell text') throw new Error('Edit changed the shell while the Browser had focus')
    shellField.remove()
    await navigate(fixture + '/a', 'Browser fixture A')
    await pageZoom(100)
    await navigate(fixture + '/history', 'Browser history fixture')
    await click('Browser back')
    await until('back history', () => address().value === fixture + '/a')
    await click('Browser forward')
    await until('forward history', () => address().value === fixture + '/history')
    const historyCount = async () => Number(await (await fetch(fixture + '/history-count')).text())
    const beforeReload = await historyCount()
    await click('Reload browser page')
    await until('reload reached the fixture', async () => await historyCount() > beforeReload)

    await navigate(fixture + '/downloads', 'Download fixture')
    await download()
    await downloadStatus('Downloads are blocked in Browser settings')
    await destinationControls()
    await changeDownloadPolicy('ask')
    await until('Browser Settings closed', dismissSetup)
    await download()
    await downloadDialog('deny')
    await downloadStatus('Download cancelled')
    await download()
    await downloadDialog('allow')
    await downloadDialog('cancel-save')
    await downloadStatus('Download cancelled')
    await download()
    await downloadDialog('allow')
    await downloadDialog('save')
    await downloadStatus('Saved report (2).txt')
    await destinationControls()
    await changeDownloadPolicy('allow')
    ;(await until('download folder setting', () => setting('button', 'Location'))).click()
    await downloadDialog('folder')
    await until('download folder saved', async () => (await browserSettings()).downloadDirectory.endsWith('/automatic downloads'))
    ;(await until('download save prompt setting', () => setting('button[role="switch"]', 'Ask where to save downloads'))).click()
    await until('download save prompt disabled', async () => (await browserSettings()).askWhereToSave === false)
    await until('Browser Settings closed', dismissSetup)
    await download()
    await downloadStatus('Saved report (3).txt')
    await destinationControls()
    const history = await showHistory()
    const entries = await until('five new and one imported download history entries', () => {
      const rows = historyRows(history)
      return rows.length === 6 && rows
    })
    if (entries.filter(row => row.textContent.includes('cancelled')).length !== 3) {
      throw new Error('blocked or cancelled downloads are missing from history')
    }
    const imported = entries.find(row => row.textContent.includes('legacy report.txt'))
    if (!imported || !imported.textContent.includes('completed')) throw new Error('the Electron download record was not imported')
    historyButton(imported, 'Open').click()
    await new Promise(resolve => setTimeout(resolve, 0))
    await until('Open enabled after opening the imported file', () => historyButton(imported, 'Open'))
    const search = history.querySelector('input[type="search"]')
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(search, 'automatic downloads')
    search.dispatchEvent(new Event('input', { bubbles: true }))
    const found = await until('search found the automatic download', () => {
      const rows = historyRows(history)
      return rows.length === 1 && rows[0].textContent.includes('report (3).txt') && rows[0]
    })
    historyButton(found, 'Open').click()
    await new Promise(resolve => setTimeout(resolve, 0))
    ;(await until('Remove enabled after open', () => historyButton(found, 'Remove'))).click()
    await until('removed download absent from search', () => history.textContent.includes('No downloads match'))
    await until('Browser Settings closed', dismissSetup)

    await changeUploadPolicy('block')
    await navigate(fixture + '/uploads?single', 'Upload fixture')
    await openUploadPicker()
    await uploadStatus('Uploads are blocked in Browser settings')
    await changeUploadPolicy('ask')
    await openUploadPicker()
    await downloadDialog('upload-deny')
    await uploadStatus('Upload selection cancelled')
    await openUploadPicker()
    await downloadDialog('upload-allow')
    await downloadDialog('upload-cancel')
    await uploadStatus('Upload selection cancelled')
    await openUploadPicker()
    await downloadDialog('upload-allow')
    await downloadDialog('upload-one')
    await submitUpload(1)
    await changeUploadPolicy('allow')
    await navigate(fixture + '/uploads', 'Upload fixture')
    await openUploadPicker()
    await downloadDialog('upload-wait')
    await navigate(fixture + '/history', 'Browser history fixture')
    await uploadStatus('Upload selection cancelled')
    await navigate(fixture + '/uploads', 'Upload fixture')
    await openUploadPicker()
    await downloadDialog('upload-both')
    await submitUpload(2)
    await navigate(fixture + '/history', 'Browser history fixture')

    const auth = 'https://auth.openai.com/codex/device'
    if (!await clickLink(auth)) throw new Error('authorization link did not receive a physical click')
    await window.hydraBrowser.request({ kind: 'state' })
    await window.hydraOpenExternal('https://gemini.google.com/app')
    const rejected = await window.hydraOpenExternal('file:///tmp/fixture').then(() => false,
      error => error === 'The link must be an external HTTP or HTTPS address')
    if (!rejected || location.href !== owner || (await window.hydraBrowser.request({ kind: 'state' })).tabs.length !== 1) {
      throw new Error('system browser routing changed the app or accepted a local file')
    }

    address().focus()
    await window.hydraBrowser.request({ kind: 'state' })
    browserKey('new-tab-key')
    await until('second browser tab', () => byTitle('New tab')?.getAttribute('aria-pressed') === 'true')
    await navigate(fixture + '/b', 'Browser fixture B')
    await until('second tab has a distinct icon', async () => {
      const secondIcon = await tabIcon('Browser fixture B')
      const history = (await browserState()).tabs.find(tab => tab.title === 'Browser history fixture')
      return secondIcon && secondIcon !== firstIcon && history && !history.favicon && vectorIcon(byTitle(history.title))
    })
    browserKey('new-tab-key')
    await until('third tab opened via Ctrl+T', () => byTitle('New tab')?.getAttribute('aria-pressed') === 'true')
    const switches = [
      ['first-tab-key', 'Browser history fixture'],
      ['previous-tab-key', 'New tab'],
      ['next-tab-key', 'Browser history fixture'],
      ['second-tab-key', 'Browser fixture B'],
      ['next-tab-key', 'New tab'],
      ['close-tab-key', 'Browser fixture B'],
    ]
    for (const [key, title] of switches) {
      browserKey(key)
      await until(key + ' activated ' + title, () => byTitle(title)?.getAttribute('aria-pressed') === 'true')
    }
    const loads = async () => (await (await fetch(fixture + '/browser-b-loads')).json()).length
    for (const key of ['reload-key', 'f5-key', 'hard-reload-key', 'hard-f5-key']) {
      const before = await loads()
      browserKey(key)
      await until(key + ' reloaded the active page', async () => {
        const state = await window.hydraBrowser.request({ kind: 'state' })
        const tab = state.tabs.find(tab => tab.id === state.active)
        return tab?.url === fixture + '/b' && !tab.loading && await loads() > before
      })
    }
    await focusShellControl(address())
    browserKey('close-tab-key')
    await until('first tab retained its page when the second closed', () =>
      byTitle('Browser history fixture')?.getAttribute('aria-pressed') === 'true'
        && address()?.value === fixture + '/history')
    browserKey('close-tab-key')
    await until('last browser tab closed the surface', () => address() === null)
    const state = await window.hydraBrowser.request({ kind: 'state' })
    if (state.tabs.length !== 0 || location.href !== owner) throw new Error('Ctrl+W changed the owning window or left browser pages open')

    window.dispatchEvent(new Event('hydra:open-native-browser'))
    await navigate(fixture + '/history', 'Browser history fixture')
    let searchReady = false
    let searchAddress
    window.addEventListener('hydra-browser-smoke-search-ready', () => { searchReady = true }, { once: true })
    window.addEventListener('hydra-browser-smoke-search', event => { searchAddress = event.detail }, { once: true })
    document.title = 'hydra browser smoke capture search'
    await until('native navigation capture ready', () => searchReady)
    const query = 'Tiếng Việt & Rust + Tauri'
    await navigate(query)
    const searchTarget = new URL(await until('typed query reached the native navigation policy', () => searchAddress))
    if (searchTarget.origin !== 'https://www.google.com' || searchTarget.pathname !== '/search'
      || JSON.stringify([...searchTarget.searchParams]) !== JSON.stringify([['q', query]])) {
      throw new Error('the Browser changed the typed search query')
    }
    await navigate(location.origin)
    await until('embedded browser refused the Host address', () =>
      [...document.querySelectorAll('[role="alert"]')].some(node => node.textContent.includes('address cannot be opened')))
    const { sessionId } = await rpc('session.create', { projectless: true })
    const channel = new BroadcastChannel('hydra-browser-smoke-popout')
    try {
      let popout
      channel.addEventListener('message', event => { popout = event.data }, { once: true })
      await window.hydraOpenSessionWindow(sessionId)
      await until('pop-out Browser tab', () => popout)
      if (!popout.tab) throw new Error(popout.error ?? 'pop-out Browser has no active tab')
      const ids = (await window.hydraBrowser.downloads()).map(entry => entry.id)
      if (ids.length !== 5 || ids.join() !== popout.downloads?.join()) throw new Error('the pop-out lost the Browser download history')
      const bookmarks = (await window.hydraBrowser.bookmarks()).map(entry => entry.id)
      if (bookmarks.length !== 2 || bookmarks.join() !== popout.bookmarks?.join()) throw new Error('the pop-out lost the Browser bookmarks')
      const foreignClose = await window.hydraBrowser.request({ kind: 'close', tab: popout.tab }).then(() => true, () => false)
      if (foreignClose || (await window.hydraBrowser.request({ kind: 'state' })).tabs.length !== 1) {
        throw new Error('the main window can see or close the pop-out Browser tab')
      }
    } finally { channel.close() }

    await click('Close browser tab Browser history fixture')
    await until('main Browser detached before history manager', () => address() === null)

    await destinationControls()
    const visits = await showHistory('Browsing history')
    const importedVisit = await searchHistory(visits, 'electron legacy visit', 'Electron legacy visit')
    historyButton(importedVisit, 'Open').click()
    await until('browsing history closed after opening the visit', () => dialogName(dialog()) === 'Settings')
    await until('Browser Settings closed', dismissSetup)
    await until('imported visit opened in the embedded Browser', () => address()?.value === fixture + '/legacy-visit'
      && byTitle('Electron legacy visit')?.getAttribute('aria-pressed') === 'true')
    await until('opening the imported bookmark page kept its restored icon', async () =>
      await tabIcon('Electron legacy visit') && await bookmarkIcon('Electron legacy visit') === importedIcon)
    await navigate(fixture + '/visit-start')
    await until('redirected page', () => address()?.value === fixture + '/history'
      && byTitle('Browser history fixture')?.getAttribute('aria-pressed') === 'true')
    await navigate(fixture + '/visit-spa', 'Browser SPA start')
    await until('initial SPA visit recorded', async () => (await window.hydraBrowser.visits()).some(entry => entry.url === fixture + '/visit-spa'))
    await fetch(fixture + '/visit-spa-ready', { method: 'POST' })
    await until('same-document navigation', () => address()?.value === fixture + '/visit-spa#detail')
    await until('same-document visit recorded', async () => (await window.hydraBrowser.visits())
      .some(entry => entry.url === fixture + '/visit-spa#detail' && entry.title === 'Browser SPA detail'))
    const recorded = await window.hydraBrowser.visits()
    if (recorded.some(entry => entry.url === fixture + '/visit-start' || new URL(entry.url).origin === location.origin)) {
      throw new Error('provisional redirect or Host address was recorded')
    }
    await navigate(fixture + '/visit-remove', 'Visit to remove')
    await until('visit to remove was saved', async () => (await window.hydraBrowser.visits())
      .some(entry => entry.url === fixture + '/visit-remove' && entry.title === 'Visit to remove'))
    await destinationControls()
    const removeHistory = await showHistory('Browsing history')
    const toRemove = await searchHistory(removeHistory, 'visit to remove', 'Visit to remove')
    historyButton(toRemove, 'Remove').click()
    await until('removed visit absent from search', () => removeHistory.textContent.includes('No browsing history matches'))
    await until('Browser Settings closed', dismissSetup)
    finish('ok')
  } catch (error) {
    const state = await window.hydraBrowser.request({ kind: 'state' }).catch(reason => String(reason))
    const visits = await window.hydraBrowser.visits().then(entries => entries.slice(0, 5)).catch(reason => String(reason))
    const alerts = [...document.querySelectorAll('[role="alert"]')].map(node => node.textContent)
    finish('error', String(error.message ?? error) + ' ' + JSON.stringify({ state, visits, address: address()?.value, alerts,
      dialogs: [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].map(dialogName) }))
  }
})
