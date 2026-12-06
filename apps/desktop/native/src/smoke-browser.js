void (async () => {
  const invoke = nativeTransport.ipcRenderer.invoke
  const waitFor = async (check, description, timeout = 8_000) => {
    const deadline = performance.now() + timeout
    while (performance.now() < deadline) {
      const result = await check().catch(() => false)
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 80))
    }
    throw new Error(description)
  }
  const dismissSetupDialog = () => {
    const dialog = document.querySelector('[role="dialog"][aria-modal="true"]')
    const title = dialog?.getAttribute('aria-label') ?? document.getElementById(dialog?.getAttribute('aria-labelledby'))?.textContent
    const label = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : undefined
    if (label !== undefined) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === label)?.click()
    return title
  }
  const findButton = (root, label) => [...(root?.querySelectorAll('button') ?? [])].find(element =>
    element.getAttribute('aria-label') === label || element.textContent.trim() === label)
  const readLayout = async () => ({
    bounds: document.querySelector('[aria-label="Browser page"]')?.getBoundingClientRect().toJSON(),
    surface: await invoke('hydra-desktop:smoke-browser-surface'),
    scale: window.devicePixelRatio,
  })
  const fits = ({ bounds, surface, scale }) => bounds !== undefined && surface.visible
    && Math.abs(bounds.width * scale - surface.width) <= 3
    && Math.abs(bounds.height * scale - surface.height) <= 3
  const openBrowserSettings = async () => {
    const editMenu = await waitFor(async () => findButton(document.querySelector('[aria-label="Application menu"]'), 'Edit'),
      'The Desktop Edit menu is missing')
    editMenu.click()
    const settingsButton = await waitFor(async () => [...document.querySelectorAll('[role="menuitem"]')].find(element =>
      element.textContent.trim().startsWith('Settings')), 'The Desktop Settings menu item is missing')
    settingsButton.click()
    const settingsDialog = () => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].find(dialog =>
      (dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent) === 'Settings')
    const browserSection = await waitFor(async () => findButton(settingsDialog(), 'Browser'), 'The Browser settings section is missing')
    browserSection.click()
  }
  try {
    await waitFor(async () => document.querySelector('[aria-label="Toggle right panel"]'), 'The Hydra renderer did not mount')
    const fixture = await invoke('hydra-desktop:smoke-browser-fixture')
    const scenario = new URL(fixture).searchParams.get('smoke')
    const filePicker = scenario === 'file-picker'
    const opened = await window.hydraDesktop.browser.openUrl(fixture)
    if (opened.destination !== 'hydra' || opened.url !== fixture) throw new Error('The browser opened outside the Hydra panel')
    let layout
    const shown = await waitFor(async () => {
      const title = dismissSetupDialog()
      layout = { ...await readLayout(), modal: title, visibility: document.visibilityState }
      return fits(layout) && layout.surface
    }, 'The browser surface did not fill the renderer panel').catch(error => {
      throw new Error(`${error.message}: ${JSON.stringify(layout)}`)
    })
    const setupDialogs = setInterval(dismissSetupDialog, 80)
    let acted
    try {
      if (shown.keyboardSmoke && !filePicker && !['annotation', 'page-controls', 'page-shortcuts', 'bookmarks', 'favicon', 'document-tools', 'devtools', 'tab-menu', 'tab-shortcuts', 'context-menu', 'agent-pointer'].includes(scenario)) {
        await invoke('hydra-desktop:smoke-browser-click')
        await waitFor(() => invoke('hydra-desktop:smoke-browser-type'), 'Windows keyboard focus did not reach the Browser after a click')
      }
      if (scenario === 'favicon') {
        const browser = window.hydraDesktop.browser
        const active = async () => {
          const { activeTabId, tabs } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && !tab.loading)
        }
        const native = menu => invoke('hydra-desktop:smoke-browser-agent', { menu })
        const tabButton = id => [...document.querySelectorAll('[aria-label="Browser website tabs"] [role="tab"]')]
          .find(tab => tab.textContent.startsWith(`[${id}] `))
        const readIcon = (image, [r, g, b]) => {
          if (!image?.complete || !image.naturalWidth || !image.src.startsWith('data:image/png;base64,')) return false
          const canvas = document.createElement('canvas')
          canvas.width = canvas.height = 1
          const context = canvas.getContext('2d')
          context.drawImage(image, 0, 0, 1, 1)
          const [red, green, blue] = context.getImageData(0, 0, 1, 1).data
          return Math.abs(red - r) + Math.abs(green - g) + Math.abs(blue - b) <= 3
        }
        const blue = [27, 111, 199]
        const green = [18, 145, 74]
        const waitIcon = (id, color) => waitFor(async () => readIcon(tabButton(id)?.querySelector('img'), color), `Tab ${id} did not display its favicon`)
        const original = await waitFor(async () => {
          const tab = await active()
          return tab?.url === fixture && tab.favicon?.startsWith('data:image/png;base64,') && tab
        }, 'The main website favicon did not load')
        await waitIcon(original.id, blue)
        const star = await waitFor(async () => {
          const button = document.querySelector('button[aria-label="Bookmark this page"]')
          return button && !button.disabled && button
        }, 'The bookmark action did not become available')
        star.click()
        await waitFor(async () => (await browser.labBookmarks()).some(entry => entry.url === fixture && entry.favicon === original.favicon),
          'The Browser did not save the favicon with the bookmark').catch(error => {
          const detail = document.querySelector('[role="alert"]')?.textContent
          throw new Error(detail ? `${error.message}. ${detail}` : error.message)
        })
        if (await native('Read saved favicon') !== original.favicon) throw new Error('Reloading bookmarks changed the saved image')

        await browser.newLabTab()
        const blank = await waitFor(async () => {
          const tab = await active()
          return tab?.id !== original.id && tab?.url === 'about:blank' && tab
        }, 'The blank tab did not open')
        if (blank.favicon !== undefined) throw new Error('A blank tab retained the website icon')
        const open = path => browser.openUrl(new URL(path, fixture).href)
        await open('/green')
        await waitIcon(blank.id, green)
        await open('/late')
        await native('Wait for the slow favicon')
        const stale = await active()
        if (stale?.id !== blank.id || stale?.favicon !== undefined) throw new Error('The old icon survived a document change')
        await open('/default')
        await waitIcon(blank.id, green)
        await native('Release the slow favicon')
        await waitIcon(original.id, blue)
        await waitIcon(blank.id, green)
        await open('/dynamic')
        await waitIcon(blank.id, blue)
        await native('Change the current favicon')
        await waitIcon(blank.id, green)
        if ((await active())?.url !== new URL('/dynamic', fixture).href) throw new Error('Updating a favicon replaced the current document')
        await native('Inspect agent inventory')
        await browser.closeLabTab(original.id)
        const shelf = [...document.querySelectorAll('button')].find(button => button.textContent.trim() === 'Bookmarks')
        shelf.click()
        await waitFor(async () => {
          const button = [...document.querySelectorAll('[aria-label="Saved bookmarks"] button')]
            .find(bookmark => bookmark.textContent.trim() === 'Blue favicon')
          return readIcon(button?.querySelector('img'), blue)
        }, 'The saved website icon did not render with its tab closed')
        acted = { tabFavicons: true, bookmarkFavicon: true, delayedFaviconIgnored: true, liveFaviconUpdate: true, agentInventoryExcludesFavicons: true }
      } else if (scenario === 'agent-pointer') {
        const before = await invoke('hydra-desktop:smoke-browser-pointer')
        acted = await invoke('hydra-desktop:smoke-browser-agent')
        const after = await invoke('hydra-desktop:smoke-browser-pointer')
        if (before.x !== after.x || before.y !== after.y || before.foreground !== after.foreground)
          throw new Error(`The Windows pointer state changed during the agent pointer fixture from ${JSON.stringify(before)} to ${JSON.stringify(after)}`)
        acted.osPointerUnchanged = true
      } else if (scenario === 'context-menu') {
        const browser = window.hydraDesktop.browser
        const activeAt = async path => {
          const { tabs, activeTabId } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && tab.url === new URL(path, fixture).href && !tab.loading)
        }
        const choose = (menu, expectEnabled) => invoke('hydra-desktop:smoke-browser-agent', { menu, expectEnabled })
        const navigate = async path => {
          await browser.openUrl(new URL(path, fixture).href)
          return await waitFor(async () => activeAt(path), `The context fixture did not load ${path}`)
        }
        const verifyNewTab = async (source, menu, path) => {
          await choose(menu)
          const tab = await waitFor(async () => activeAt(path), `The context menu did not open ${path}`)
          if (tab.id === source.id) throw new Error('A context menu command replaced its source tab')
          await browser.closeLabTab(tab.id)
          await waitFor(async () => activeAt(source.url), 'The source tab did not remain open')
        }
        const link = await waitFor(async () => activeAt(fixture), 'The context link fixture did not load')
        await choose('Back', link.canGoBack === true)
        await choose('Forward', false)
        await choose('Reload', true)
        const linkCopy = await choose('Copy link address')
        await verifyNewTab(link, 'Open link in new tab', '/link-destination?q=menu#section')
        const frame = await navigate('/frame-menu')
        await choose('Back', true)
        await choose('Back')
        const back = await waitFor(async () => activeAt(fixture), 'Back from an iframe context menu did not move the user tab')
        if (back.id !== link.id) throw new Error('Back changed the selected tab')
        await choose('Forward', true)
        await choose('Forward')
        const forward = await waitFor(async () => activeAt('/frame-menu'), 'Forward did not return to the iframe page')
        if (forward.id !== frame.id) throw new Error('Forward changed the selected tab')
        await choose('Reload')
        await waitFor(async () => {
          const tab = await activeAt('/frame-menu')
          return tab?.id === forward.id && tab.title !== forward.title && tab.title.startsWith('Context frame ')
        }, 'Reload from an iframe context menu did not reload the top-level page')
        await verifyNewTab(frame, 'Open link in new tab', '/link-destination?q=menu#section')
        const image = await navigate('/image-menu')
        const imageCopy = await choose('Copy image address')
        await verifyNewTab(image, 'Open image in new tab', '/context-image.png')
        await choose('Image download policy')
        const source = await navigate('/selection-menu')
        await choose('Copy')
        const { searchParams } = new URL(fixture)
        const verifySearch = searchParams.get('search') === '1'
        let searchTab
        const trackSearch = ({ tabs, activeTabId }) => {
          const tab = tabs.find(tab => tab.id === activeTabId && tab.id !== source.id)
          if (!tab) return
          const target = new URL(tab.url, source.url)
          if (target.origin === 'https://www.google.com' && target.pathname === '/search'
            && target.searchParams.get('q') === 'Hydra menu & text + thử 🔍') searchTab = tab
        }
        const stopTracking = browser.onLabTabs(trackSearch)
        try {
          await choose('Search Google for')
          if (verifySearch) {
            await waitFor(async () => {
              trackSearch(await browser.labTabs())
              return searchTab
            }, 'Searching the selection did not navigate a new user tab to the exact Google query', 15_000)
            if (!(await browser.labTabs()).tabs.some(tab => tab.id === source.id && tab.url === source.url))
              throw new Error('Searching the selection replaced its source page')
            await browser.closeLabTab(searchTab.id)
          }
        } finally { stopTracking() }
        acted = { contextLink: true, contextFrameLink: true, contextNavigation: true, contextImage: true, contextDownloads: true,
          contextSelectionMenu: true, contextCopyPayload: true, ...(verifySearch ? { contextSearch: true } : {}),
          ...(searchParams.get('copyReceipt') === '1' ? { contextCopyReceipts: [linkCopy, imageCopy] } : {}) }
      } else if (scenario === 'page-shortcuts') {
        if (!shown.keyboardSmoke) throw new Error('The page-shortcut fixture requires Browser keyboard smoke')
        const browser = window.hydraDesktop.browser
        const native = menu => invoke('hydra-desktop:smoke-browser-agent', { menu })
        const active = async () => {
          const { tabs, activeTabId } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && !tab.loading)
        }
        const userTab = await waitFor(async () => {
          const tab = await active()
          return tab?.url === fixture && tab
        }, 'The page shortcut fixture did not load')
        await browser.newLabTab()
        const assignedUrl = new URL('/shortcut-agent', fixture).href
        const { tabId: assigned } = await browser.openUrl(assignedUrl)
        const agent = invoke('hydra-desktop:smoke-browser-agent', { tabId: assigned })
        void agent.catch(() => {})
        try {
          await waitFor(async () => (await browser.labStatus()).tabId === assigned, 'The agent did not claim its page shortcut tab')
          await browser.selectLabTab(userTab.id)
          const applyKey = async (key, observe) => {
            for (let attempt = 0; attempt < 3; attempt++) {
              await native(key)
              const result = await waitFor(observe, `${key} did not take effect`, 1_500).catch(() => undefined)
              if (result) return result
            }
            throw new Error(`${key} did not take effect`)
          }
          for (const [key, hard] of [['F5 shortcut', false], ['Ctrl+R shortcut', false],
            ['Shift+F5 shortcut', true], ['Ctrl+Shift+R shortcut', true]]) {
            const before = await native('Read page shortcut visits')
            const after = await applyKey(key, async () => {
              const observed = await native('Read page shortcut visits')
              const visit = observed.visits.at(-1)
              const tab = await active()
              return observed.visits.length > before.visits.length && tab?.title === visit.title && { ...observed, visit, tab }
            })
            if (after.visits.length !== before.visits.length + 1 || after.tab.id !== userTab.id
              || after.tab.url !== fixture || after.visit.path !== '/fixture') throw new Error(`${key} reloaded the wrong page`)
            if (after.visit.cacheControl.includes('no-cache') !== hard || (hard && after.assets <= before.assets))
              throw new Error(`${key} returned unexpected cache behavior: ${JSON.stringify(after.visit)}`)
            if ((await browser.labStatus()).tabId !== assigned) throw new Error(`${key} changed the agent assignment`)
          }
          await browser.selectLabTab(assigned)
          await waitFor(async () => (await active())?.id === assigned, 'The agent tab did not become visible')
          const address = await waitFor(async () => document.querySelector('input[aria-label="Website URL"]'), 'The Browser address field is missing')
          const before = await native('Read page shortcut visits')
          await native('F5 shortcut')
          const addressFocused = () => document.hasFocus() && document.activeElement === address
          if (addressFocused()) throw new Error('The address field was focused before the Ctrl+L fixture')
          await native('Agent address shortcut')
          await new Promise(resolve => requestAnimationFrame(resolve))
          if (addressFocused()) throw new Error('The agent key focused the user address field')
          await applyKey('Address shortcut', async () => addressFocused()
            && address.value === assignedUrl && address.selectionStart === 0 && address.selectionEnd === assignedUrl.length)
          if ((await native('Read page shortcut visits')).visits.length !== before.visits.length)
            throw new Error('F5 reloaded the tab assigned to the agent')
          const destination = new URL('/shortcut-destination', fixture).href
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(address, destination)
          address.dispatchEvent(new Event('input', { bubbles: true }))
          address.form.requestSubmit()
          const opened = await waitFor(async () => {
            const tab = await active()
            return tab?.url === destination && tab
          }, 'The Browser address form did not open the typed URL')
          if (opened.id === assigned || (await browser.labStatus()).tabId !== assigned)
            throw new Error('Opening the typed address replaced the agent tab')
        } finally { await browser.stopLabTask() }
        if ((await agent).tabId !== assigned) throw new Error('The agent lost the shortcut fixture tab')
        acted = { normalReload: true, cacheBypass: true, addressFocus: true, tabAssignment: true }
      } else if (scenario === 'tab-shortcuts') {
        if (!shown.keyboardSmoke) throw new Error('The tab-switch fixture requires Browser keyboard smoke')
        const browser = window.hydraDesktop.browser
        const readSelection = async () => {
          const { tabs, activeTabId } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && !tab.loading)
        }
        const first = await waitFor(async () => {
          const tab = await readSelection()
          return tab?.url === fixture && tab
        }, 'The first shortcut tab did not load')
        await browser.newLabTab()
        const { tabId: assigned } = await browser.openUrl(fixture)
        if (first.id === assigned) throw new Error('The shortcut fixture did not create a separate agent tab')
        const agent = invoke('hydra-desktop:smoke-browser-agent', { tabId: assigned })
        void agent.catch(() => {})
        let shortcutRetries = 0
        try {
          await waitFor(async () => (await browser.labStatus()).tabId === assigned, 'The agent did not claim the shortcut tab')
          await browser.selectLabTab(first.id)
          const shortcut = menu => invoke('hydra-desktop:smoke-browser-agent', { menu })
          const pointer = await invoke('hydra-desktop:smoke-browser-pointer')
          await shortcut('New tab shortcut')
          const blank = await waitFor(async () => {
            const tab = await readSelection()
            return tab?.url === 'about:blank' && tab.id !== first.id && tab.id !== assigned && tab
          }, 'Ctrl+T did not open a new user tab')
          const page = await browser.openUrl(new URL('/other', fixture).href)
          if (page.tabId !== blank.id) throw new Error('The new tab did not load the keyboard fixture')
          const expectShortcut = async (name, id) => {
            const previous = await waitFor(readSelection, 'The active shortcut tab is unavailable')
            for (let attempt = 0; attempt < 3; attempt++) {
              await shortcut(name)
              const changed = await waitFor(async () => {
                const tab = await readSelection()
                return tab?.id !== previous.id && tab
              }, `${name} had no effect`, 1_200).catch(() => undefined)
              if (changed) {
                if (changed.id !== id) throw new Error(`${name} selected tab ${changed.id} instead of ${id}`)
                if ((await browser.labStatus()).tabId !== assigned) throw new Error(`${name} changed the agent tab assignment`)
                return
              }
              await browser.readLabSiteInfo(previous.id, previous.url)
              if (attempt < 2) shortcutRetries++
            }
            throw new Error(`${name} did not select tab ${id}`)
          }
          await expectShortcut('Next tab shortcut', first.id)
          await expectShortcut('Previous tab shortcut', blank.id)
          await expectShortcut('Second tab shortcut', assigned)
          await shortcut('Agent tab shortcuts')
          await expectShortcut('Next tab shortcut', blank.id)
          await expectShortcut('First tab shortcut', first.id)
          await expectShortcut('Third tab shortcut', blank.id)
          await expectShortcut('Close tab shortcut', first.id)
          if ((await browser.labTabs()).tabs.some(tab => tab.id === blank.id)) throw new Error('Ctrl+W did not close the user tab')
          const after = await invoke('hydra-desktop:smoke-browser-pointer')
          if (pointer.x !== after.x || pointer.y !== after.y) throw new Error('The keyboard fixture moved the Windows pointer')
        } finally { await browser.stopLabTask() }
        if ((await agent).tabId !== assigned) throw new Error('The agent lost its shortcut fixture tab')
        acted = { tabSwitchShortcuts: true, tabAssignment: true, pointerUnchanged: true, shortcutRetries }
      } else if (scenario === 'tab-menu') {
        const browser = window.hydraDesktop.browser
        const active = async () => {
          const { tabs, activeTabId } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && !tab.loading)
        }
        const first = await waitFor(async () => {
          const tab = await active()
          return tab?.url === fixture && /^Tab fixture \d+$/u.test(tab.title) && tab
        }, 'The tab menu fixture did not load')
        const siteInfoButton = () => document.querySelector('button[aria-label="Site information"]')
        const siteInfo = () => document.querySelector('[role="group"][aria-label="Site information"]')
        siteInfoButton().click()
        await waitFor(async () => {
          const details = siteInfo()?.textContent ?? ''
          return details.includes(new URL(fixture).origin) && details.includes('unencrypted HTTP connection')
        }, 'Site information did not display the active HTTP origin')
        const stale = await browser.readLabSiteInfo(first.id, new URL('/other', fixture).href).then(() => false, () => true)
        if (!stale) throw new Error('The site information request accepted an address from another document')
        await browser.newLabTab()
        const empty = await waitFor(async () => {
          const tab = await active()
          return tab?.id !== first.id && tab?.url === 'about:blank' && tab
        }, 'The blank website tab did not open')
        await waitFor(async () => siteInfoButton()?.getAttribute('aria-expanded') === 'false' && !siteInfo(),
          'Site information stayed open after switching to the blank tab')
        const hidden = await browser.readLabSiteInfo(first.id, fixture).then(() => false, () => true)
        if (!hidden) throw new Error('The site information request accepted a background tab')
        siteInfoButton().click()
        await waitFor(async () => siteInfo()?.textContent.includes('uses no website connection'), 'The blank tab showed website connection information')
        const noTls = new URL(fixture)
        noTls.protocol = 'https:'
        if (await browser.openUrl(noTls.href).then(() => true, () => false)) throw new Error('HTTPS unexpectedly loaded on the HTTP fixture port')
        const failed = await waitFor(async () => {
          const tab = await active()
          return tab?.id === empty.id && tab
        }, 'The failed HTTPS tab did not settle')
        if ((await browser.readLabSiteInfo(failed.id, failed.url)).connection === 'https')
          throw new Error('The site information marked a failed TLS connection as encrypted')
        const tlsProbe = new URL(fixture).searchParams.get('tls')
        if (tlsProbe !== null) {
          const origin = new URL(tlsProbe).origin
          const opened = await browser.openUrl(tlsProbe)
          if (!opened.success || opened.tabId !== empty.id) throw new Error('The HTTPS test page failed to open in the user tab')
          const encrypted = await waitFor(async () => {
            const tab = await active()
            return tab?.id === empty.id && new URL(tab.url).origin === origin && tab
          }, 'The HTTPS test page did not settle in the user tab')
          const info = await browser.readLabSiteInfo(encrypted.id, encrypted.url)
          if (info.connection !== 'https' || info.origin !== origin)
            throw new Error(`Site information did not verify the HTTPS connection: ${JSON.stringify(info)}`)
          const button = await waitFor(async () => siteInfoButton(), 'The HTTPS site information control was missing')
          if (button.getAttribute('aria-expanded') === 'false') button.click()
          await waitFor(async () => {
            const details = siteInfo()?.textContent ?? ''
            return details.includes(origin) && details.includes('uses an encrypted HTTPS connection')
          }, 'The displayed Site information did not describe the HTTPS connection')
        }
        await browser.closeLabTab(empty.id)
        await waitFor(async () => (await active())?.id === first.id, 'Closing the blank tab did not return to the original page')
        const contextAction = async (id, label, keyboard = false) => {
          const button = await waitFor(async () => {
            const tab = [...document.querySelectorAll('[role="tablist"][aria-label="Browser website tabs"] [role="tab"]')]
              .find(element => element.textContent.trim().startsWith(`[${id}] `))
            if (!tab) return false
            if (tab.getAttribute('aria-expanded') === 'false') {
              const event = keyboard
                ? new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true, cancelable: true })
                : new MouseEvent('contextmenu', { button: 2, bubbles: true, cancelable: true })
              tab.dispatchEvent(event)
            }
            return [...document.querySelectorAll(`[aria-label="Actions for tab ${id}"] button`)]
              .find(control => control.textContent.trim() === label && !control.disabled)
          }, `The tab did not offer ${label}`)
          button.click()
        }
        await contextAction(first.id, 'Mute tab', true)
        await waitFor(async () => (await browser.labTabs()).tabs.some(tab => tab.id === first.id && tab.muted), 'The tab was not muted')
        await contextAction(first.id, 'Duplicate tab')
        const second = await waitFor(async () => {
          const tab = await active()
          return tab?.url === fixture && tab.id !== first.id && tab
        }, 'Duplicate tab did not open the saved address in a new tab')
        if (second.muted) throw new Error('Duplicating the tab copied the audio mute')
        await contextAction(first.id, 'Unmute tab')
        await waitFor(async () => (await browser.labTabs()).tabs.some(tab => tab.id === first.id && !tab.muted), 'The tab was not unmuted')
        await contextAction(first.id, 'Reload tab')
        await waitFor(async () => (await browser.labTabs()).tabs.some(tab => tab.id === first.id && tab.title !== first.title && !tab.loading), 'Reload did not target the background tab')
        if ((await active())?.id !== second.id) throw new Error('The background tab reload changed the user selection')
        const moreTab = async () => {
          await browser.newLabTab()
          return (await browser.openUrl(new URL('/other', fixture).href)).tabId
        }
        const third = await moreTab()
        const fourth = await moreTab()
        const fifth = await moreTab()
        await browser.selectLabTab(third)
        await browser.closeLabTab(third)
        await waitFor(async () => (await active())?.id === fourth, 'Closing a middle tab did not select its right neighbor')
        const agent = invoke('hydra-desktop:smoke-browser-agent', { tabId: second.id })
        void agent.catch(() => {})
        try {
          await waitFor(async () => (await browser.labStatus()).tabId === second.id, 'The agent did not claim the second tab')
          await browser.selectLabTab(second.id)
          await waitFor(async () => (await active())?.id === second.id, 'The assigned tab was unavailable for site information')
          if ((await browser.readLabSiteInfo(second.id, fixture)).connection !== 'http' || (await browser.labStatus()).tabId !== second.id)
            throw new Error('Reading site information changed the agent tab assignment')
          await browser.selectLabTab(fifth)
          await contextAction(first.id, 'Close tabs to the right')
          await waitFor(async () => (await browser.labTabs()).tabs.every(tab => tab.id !== fourth && tab.id !== fifth), 'Close tabs to the right did not close the user tabs')
          if ((await active())?.id !== first.id || (await browser.labStatus()).tabId !== second.id) throw new Error('Closing tabs to the right changed the retained tab assignment')
          if (shown.keyboardSmoke) {
            const shortcut = menu => invoke('hydra-desktop:smoke-browser-agent', { menu })
            const before = await invoke('hydra-desktop:smoke-browser-pointer')
            await shortcut('New tab shortcut')
            const blank = await waitFor(async () => {
              const tab = await active()
              return tab?.url === 'about:blank' && tab.id !== first.id && tab.id !== second.id && tab
            }, 'Ctrl+T did not open a new user tab')
            if ((await browser.labStatus()).tabId !== second.id) throw new Error('Ctrl+T changed the agent tab assignment')
            const page = await browser.openUrl(new URL('/other', fixture).href)
            if (page.tabId !== blank.id) throw new Error('The shortcut tab did not load the keyboard fixture')
            await shortcut('Close tab shortcut')
            await waitFor(async () => (await browser.labTabs()).tabs.every(tab => tab.id !== blank.id), 'Ctrl+W did not close the user tab')
            if ((await browser.labTabs()).activeTabId !== first.id) throw new Error('Ctrl+W did not return to the remaining user tab')
            if ((await browser.labStatus()).tabId !== second.id) throw new Error('Ctrl+W changed the agent tab assignment')
            const after = await invoke('hydra-desktop:smoke-browser-pointer')
            if (before.x !== after.x || before.y !== after.y) throw new Error('The keyboard fixture moved the Windows pointer')
          }
          const extra = await moreTab()
          await contextAction(second.id, 'Close other tabs')
          await waitFor(async () => {
            const { tabs, activeTabId } = await browser.labTabs()
            return activeTabId === second.id && tabs.length === 1 && tabs[0].id === second.id
          }, `Close other tabs did not remove the visible tab ${extra} and keep the assigned tab`)
          if ((await browser.labStatus()).tabId !== second.id) throw new Error('Closing the user tabs ended the agent task')
          await browser.closeLabTab(await moreTab())
          await waitFor(async () => {
            const { tabs, activeTabId } = await browser.labTabs()
            return activeTabId === second.id && tabs.length === 1
          }, 'Closing the last user tab did not leave the assigned tab visible')
        } finally { await browser.stopLabTask() }
        if ((await agent).tabId !== second.id) throw new Error('The fixture agent lost its assigned tab')
        const documentUrl = new URL(fixture)
        documentUrl.hash = ''
        const sourceUrl = `view-source:${documentUrl.href}`
        const sourceTab = async () => {
          const tab = await active()
          return tab?.sourceReady === true && tab.url === sourceUrl && tab
        }
        await browser.viewLabSource(second.id, fixture)
        const source = await waitFor(sourceTab, 'The source tab did not load')
        await contextAction(source.id, 'Duplicate tab')
        const copy = await waitFor(async () => {
          const tab = await sourceTab()
          return tab && tab.id !== source.id && tab
        }, 'Duplicate tab did not open the source in a separate tab')
        await browser.closeLabTab(copy.id)
        await browser.closeLabTab(source.id)
        acted = { tabMenu: true, tabShortcuts: shown.keyboardSmoke, tabAudio: true, bulkCloseKeepsAgent: true, duplicateSource: true,
          siteInformation: true, ...(tlsProbe !== null ? { siteInformationHttps: true } : {}) }
      } else if (scenario === 'devtools') {
        const browser = window.hydraDesktop.browser
        const target = async (url) => {
          const { activeTabId, tabs } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && tab.url === url && !tab.loading)
        }
        const first = await waitFor(async () => target(fixture), 'The DevTools fixture did not load')
        const waitTools = async (id, shown) => await waitFor(async () => {
          const tab = (await browser.labTabs()).tabs.find(tab => tab.id === id)
          return tab && (tab.devToolsOpen === true) === shown && tab
        }, `Developer Tools did not ${shown ? 'open' : 'close'} on the expected tab`)
        const toggleMenu = async () => {
          const menu = await waitFor(async () => {
            const control = document.querySelector('button[aria-label="Page actions"]')
            return control && !control.disabled && control
          }, 'The Browser page actions were unavailable')
          menu.click()
          const action = await waitFor(async () => [...document.querySelectorAll('[role="group"][aria-label="Page actions"] button')]
            .find(button => button.textContent.trim() === 'Developer Tools' && !button.disabled), 'Developer Tools was missing from Page actions')
          action.click()
        }
        const native = (menu, url) => invoke('hydra-desktop:smoke-browser-agent', { menu, url })
        await toggleMenu()
        await waitTools(first.id, true)
        await native('Verify DevTools window', fixture)
        await toggleMenu()
        await waitTools(first.id, false)
        await native('Verify DevTools closed', fixture)
        if (shown.keyboardSmoke) {
          await native('DevTools shortcut')
          await waitTools(first.id, true)
          await native('Verify DevTools window', fixture)
          await toggleMenu()
          await native('Verify DevTools closed', fixture)
          await native('Inspect menu')
          await waitTools(first.id, true)
          await native('Verify inspected element', fixture)
        } else await toggleMenu()

        const otherUrl = new URL('/other', fixture).href
        await browser.newLabTab()
        await browser.openUrl(otherUrl)
        const second = await waitFor(async () => target(otherUrl), 'The second DevTools tab did not load')
        await toggleMenu()
        await waitTools(second.id, true)
        await native('Verify DevTools window', otherUrl)
        const agent = invoke('hydra-desktop:smoke-browser-agent', { tabId: first.id })
        void agent.catch(() => {})
        try {
          await waitFor(async () => (await browser.labStatus()).tabId === first.id, 'The agent did not claim the original inspected tab')
          await waitTools(first.id, false)
          await native('Verify DevTools closed', fixture)
          await native('Verify DevTools window', otherUrl)
          if ((await target(otherUrl))?.id !== second.id) throw new Error('The handoff changed the selected user tab')
          await browser.closeLabTab(second.id)
          await native('Verify DevTools closed', otherUrl)
          await waitFor(async () => (await target(fixture))?.id === first.id, 'Closing the user tab did not return to the agent tab')
          const denied = await browser.toggleLabDevTools(first.id, fixture).then(() => '', error => error.message)
          if (!/unavailable/iu.test(denied)) throw new Error('Developer Tools could open on the agent-owned tab')
        } finally { await browser.stopLabTask() }
        if ((await agent).tabId !== first.id) throw new Error('The agent lost its assigned tab')

        await toggleMenu()
        await waitTools(first.id, true)
        await native('Verify DevTools window', fixture)
        acted = { developerTools: true, inspectedElement: shown.keyboardSmoke, devtoolsHandoff: true, detachedWindowClosedWithTab: true }
      } else if (scenario === 'document-tools') {
        const browser = window.hydraDesktop.browser
        const active = async () => {
          const { activeTabId, tabs } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && !tab.loading)
        }
        const original = await waitFor(async () => {
          const tab = await active()
          return tab?.url === fixture && tab.title === 'Document tools fixture' && tab
        }, 'The document tools fixture did not finish loading')
        const marker = 'hydra-doc-source-literal'
        const findMarker = async (tabId, label) => {
          let problem
          return await waitFor(async () => {
            if ((await active())?.id !== tabId || !(await invoke('hydra-desktop:smoke-browser-surface')).visible) return false
            return await browser.findLabPage(tabId, 'search', marker).catch(error => { problem = error.message; return false })
          }, `Could not search ${label}`).catch(error => { throw new Error(`${error.message}. ${problem ?? ''}`) })
        }
        const initial = await findMarker(original.id, 'the original document')
        if (initial?.count !== 0) throw new Error('The source marker was already visible in the normal page')
        await browser.findLabPage(original.id, 'clear')
        const menuButton = () => document.querySelector('button[aria-label="Page actions"]')
        const selectAction = async label => {
          const control = await waitFor(async () => {
            const button = menuButton()
            return button && !button.disabled && button
          }, 'The Page actions button was unavailable')
          control.click()
          const item = await waitFor(async () => [...document.querySelectorAll('[role="group"][aria-label="Page actions"] button')]
            .find(button => button.textContent.trim() === label && !button.disabled), `The Page actions menu did not offer ${label}`)
          item.click()
        }
        const readSource = async label => {
          const tab = await waitFor(async () => {
            const current = await active()
            return current?.sourceReady === true && current.url === `view-source:${fixture}` && current
          }, `The ${label} action did not show the source tab`).catch(async error => {
            throw new Error(`${error.message}. Alert: ${document.querySelector('[role="alert"]')?.textContent}. Tabs: ${JSON.stringify(await browser.labTabs())}`)
          })
          const found = await findMarker(tab.id, label)
          if (tab.id === original.id || found?.count !== 1) throw new Error('The tab did not display the original HTML markup')
          await browser.findLabPage(tab.id, 'clear')
          return tab
        }
        await selectAction('View page source')
        const source = await readSource('Page actions')
        await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Verify source scoping', tabId: source.id })
        await browser.closeLabTab(source.id)
        await waitFor(async () => (await active())?.id === original.id, 'Closing the source tab did not return to the original page')
        if (shown.keyboardSmoke) {
          for (const menu of ['Source shortcut', 'Source menu']) {
            await invoke('hydra-desktop:smoke-browser-agent', { menu })
            const tab = await readSource(menu)
            await browser.closeLabTab(tab.id)
            await waitFor(async () => (await active())?.id === original.id, 'Closing the source tab did not return to the original page')
          }
        }
        await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Verify source activity' })
        const savePdf = new URL(fixture).searchParams.get('savePdf') === '1'
        if (savePdf) {
          await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Prepare PDF export' })
          await selectAction('Save as PDF…')
          await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Cancel PDF export' })
          await selectAction('Save as PDF…')
          await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Save PDF export' })
        }
        const printOptions = new URL(fixture).searchParams
        const pagePrint = printOptions.get('pagePrint') === '1'
        if (shown.keyboardSmoke && !pagePrint) await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Print shortcut' })
        const print = async menu => {
          const previousPrintWindows = await invoke('hydra-desktop:smoke-browser-agent', { menu: 'List print windows' })
          if (pagePrint) await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Request page print' })
          else await selectAction('Print…')
          return await invoke('hydra-desktop:smoke-browser-agent', { menu, previousPrintWindows })
        }
        const printWindow = pagePrint ? undefined : await print('Cancel print')
        const printResult = !pagePrint && printOptions.get('printPdf') === '1' && await print('Print to PDF')
        if (shown.keyboardSmoke && !pagePrint) await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Print menu' })
        const printSelectorPendingAtShutdown = printOptions.get('shutdownPrintSelector') === '1'
        if (printSelectorPendingAtShutdown) await print('Inspect print')
        acted = { viewSource: true, sourceOnlyUser: true, sourceShortcut: shown.keyboardSmoke, savePdf, printDialogCanceled: !pagePrint, printWindow, pagePrint,
          printPdf: printResult === true, printOutputPendingAtShutdown: printResult === 'pending-print-output', printSelectorPendingAtShutdown }
      } else if (scenario === 'bookmarks') {
        const browser = window.hydraDesktop.browser
        const title = 'Bookmark fixture page'
        const star = () => document.querySelector('[aria-label="Bookmark this page"]')
        const shelf = () => [...document.querySelectorAll('button')].find(button => button.textContent.trim() === 'Bookmarks')
        const saved = () => [...document.querySelectorAll('[aria-label="Saved bookmarks"] button')].find(button => button.textContent === title)
        const active = async url => {
          const { activeTabId, tabs } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && tab.url === url && !tab.loading)
        }
        const tab = await waitFor(async () => {
          const value = await active(fixture)
          const button = star()
          return value?.title === title && button && !button.disabled && value
        }, 'The fixture could not be bookmarked')
        if (shown.keyboardSmoke) await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Bookmark shortcut' })
        else star().click()
        const entry = await waitFor(async () => {
          const entries = await browser.labBookmarks()
          return star()?.getAttribute('aria-pressed') === 'true' && entries.length === 1 && entries[0]
        }, 'The Browser did not bookmark the visible page')
        if (entry.title !== title || entry.url !== fixture) throw new Error('The bookmark omitted the exact title or address')
        star().click()
        await waitFor(async () => star()?.getAttribute('aria-pressed') === 'false'
          && (await browser.labBookmarks()).length === 0, 'The star did not remove the bookmark')
        await waitFor(async () => star() && !star().disabled, 'The bookmark button did not return to idle')
        star().click()
        const savedEntry = await waitFor(async () => (await browser.labBookmarks())[0], 'The Browser did not persist the new bookmark')
        await browser.clearData('history')
        if ((await browser.labBookmarks())[0]?.id !== savedEntry.id) throw new Error('Clearing history removed the bookmark')

        const otherUrl = new URL('/other', fixture).href
        await browser.openUrl(otherUrl)
        await waitFor(async () => (await active(otherUrl))?.id === tab.id, 'The fixture did not navigate away')
        const stale = await browser.toggleLabBookmark(tab.id, fixture).then(() => '', error => error.message)
        if (!stale.includes('page changed')) throw new Error('A stale save did not detect the document change')
        const agent = invoke('hydra-desktop:smoke-browser-agent')
        void agent.catch(() => {})
        try {
          await waitFor(async () => (await browser.labStatus()).tabId === tab.id, 'The agent did not receive the first tab')
          shelf().click()
          await waitFor(async () => saved() && !saved().disabled, 'The visible Browser did not show the saved bookmark')
          saved().click()
          const newTab = await waitFor(async () => active(fixture), 'The bookmark did not open in the Browser panel')
          if (newTab.id === tab.id || (await browser.labStatus()).tabId !== tab.id) throw new Error('Opening a bookmark interfered with the agent tab')
          if (!(await browser.labTabs()).tabs.some(item => item.id === tab.id && item.url === otherUrl)) throw new Error('The assigned tab was navigated by the user bookmark')
        } finally { await browser.stopLabTask() }
        if ((await agent).tabId !== tab.id) throw new Error('The fixture agent lost its tab assignment')

        const current = await active(fixture)
        const exact = await browser.openLabBookmark(current.id, savedEntry.id)
        if (exact.url !== fixture || exact.tabId !== current.id) throw new Error('Reopening the current bookmark lost its tab')
        const otherFragment = new URL('#other', fixture).href
        await browser.openUrl(otherFragment)
        await waitFor(async () => (await active(otherFragment))?.id === current.id, 'The fixture did not change its fragment')
        const fragment = await browser.openLabBookmark(current.id, savedEntry.id)
        if (fragment.url !== fixture || fragment.tabId !== current.id) throw new Error('The bookmark did not restore the original fragment')

        const origin = new URL(fixture).origin
        await browser.openUrl(otherUrl)
        await browser.setSite({ origin, access: 'block', media: 'default' })
        const userNavigation = await browser.openLabBookmark(current.id, savedEntry.id)
        if (userNavigation.url !== fixture || userNavigation.tabId !== current.id) throw new Error('User bookmark navigation lost the selected page')
        await browser.newLabTab()
        await waitFor(async () => active('about:blank'), 'The new user tab did not settle before the agent rule check')
        await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Agent navigation rule' })
        await browser.selectLabTab(current.id)
        await browser.removeSite(origin)
        if (shelf().getAttribute('aria-expanded') !== 'true') shelf().click()
        const remove = await waitFor(async () => document.querySelector(`[aria-label="Remove bookmark ${title}"]`), 'The bookmark removal control was missing')
        remove.click()
        await waitFor(async () => !saved() && (await browser.labBookmarks()).length === 0, 'The bookmark removal was not persisted')
        acted = { bookmarks: true, bookmarkShortcut: shown.keyboardSmoke, bookmarkPolicy: true, bookmarkTabIsolation: true, bookmarksSurviveHistoryClear: true }
      } else if (scenario === 'page-controls') {
        const browser = window.hydraDesktop.browser
        const active = async () => {
          const { activeTabId, tabs } = await browser.labTabs()
          return tabs.find(tab => tab.id === activeTabId && !tab.loading)
        }
        const button = label => document.querySelector(`button[aria-label="${label}"]`)
        const clickButton = async label => {
          const control = await waitFor(async () => {
            const candidate = button(label)
            return candidate && !candidate.disabled && candidate
          }, `The Browser ${label} control was unavailable`)
          control.click()
        }
        const searchInput = () => document.querySelector('input[aria-label="Find text on this page"]')
        const searchResult = () => document.querySelector('[role="search"][aria-label="Find in page"] [role="status"]')?.textContent
        const typeSearch = async (text, expected) => {
          const input = await waitFor(async () => searchInput(), 'The find bar did not open')
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, text)
          input.dispatchEvent(new Event('input', { bubbles: true }))
          const observed = await waitFor(async () => {
            const result = searchResult()
            return (typeof expected === 'string' ? result === expected : expected.test(result ?? '')) && result
          }, `Find did not show ${expected}`).catch(error => {
            throw new Error(`${error.message}. Result: ${searchResult()}. Alert: ${document.querySelector('[role="alert"]')?.textContent}`)
          })
          return observed
        }
        const tabId = await waitFor(async () => (await active())?.id, 'The page controls fixture did not settle')
        if (shown.keyboardSmoke) await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Find shortcut' })
        else await clickButton('Find in page')
        await waitFor(async () => searchInput() !== null && document.activeElement === searchInput(), 'Find did not focus the query field')
        const initialMatch = Number((await typeSearch('hydra quartz', /^[1-3] of 3$/u))[0])
        const nextMatch = initialMatch % 3 + 1
        const previousMatch = (initialMatch + 1) % 3 + 1
        await clickButton('Next match')
        await waitFor(async () => searchResult() === `${nextMatch} of 3`, 'Find did not advance to the next match')
        await clickButton('Previous match')
        await waitFor(async () => searchResult() === `${initialMatch} of 3`, 'Find did not return to the initial match')
        await clickButton('Previous match')
        await waitFor(async () => searchResult() === `${previousMatch} of 3`, 'Find did not select the preceding match')
        await typeSearch('missing match', 'No matches')
        searchInput().dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
        await waitFor(async () => searchInput() === null, 'Escape did not close the find bar')
        if (await browser.findLabPage(tabId, 'next') !== null) throw new Error('Closing find left its search active')

        const readScale = async (page = new URL(fixture).pathname) => {
          const probe = new URL('/zoom-probe', fixture)
          probe.searchParams.set('page', page)
          return (await fetch(probe)).json()
        }
        const scale = await waitFor(readScale, 'The fixture did not report its baseline scale')
        const waitForZoom = async (percent) => {
          await waitFor(async () => (await active())?.zoomPercent === percent && button(`Page zoom, ${percent}%`) !== null
            && Math.abs((await readScale()) / scale - percent / 100) < 0.025,
          `The rendered page or Browser panel did not apply ${percent}% zoom`)
        }
        await clickButton('Page zoom, 100%')
        await clickButton('Zoom page in')
        await waitForZoom(110)
        await clickButton('Zoom page out')
        await waitForZoom(100)
        await clickButton('Zoom page out')
        await waitForZoom(90)
        await clickButton('Reset page zoom')
        await waitForZoom(100)
        if (shown.keyboardSmoke) {
          await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Zoom in shortcut' })
          await waitForZoom(110)
          await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Reset zoom shortcut' })
          await waitForZoom(100)
        }

        const agent = invoke('hydra-desktop:smoke-browser-agent')
        void agent.catch(() => {})
        try {
          await waitFor(async () => (await browser.labStatus()).tabId === tabId, 'The first tab was not assigned to the fixture agent')
          await browser.newLabTab()
          const other = await browser.openUrl(new URL('/other', fixture).href)
          await waitFor(async () => (await active())?.id === other.tabId, 'The second tab did not become the visible user tab')
          await clickButton('Find in page')
          await typeSearch('Other user tab', '1 of 1')
          await typeSearch('hydra quartz', 'No matches')
          const otherScale = await waitFor(() => readScale('/other'), 'The second tab did not report its baseline scale')
          if (shown.keyboardSmoke) await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Zoom in shortcut' })
          else await browser.zoomLabPage(other.tabId, 'in')
          await waitFor(async () => (await active())?.zoomPercent === 110
            && Math.abs((await readScale('/other')) / otherScale - 1.1) < 0.025,
          'The second tab did not zoom independently at the shared hostname')
          const find = await browser.findLabPage(tabId, 'search', 'Hydra').then(() => '', error => error.message)
          if (!find.includes('visible page')) throw new Error('Find sent a user query to the assigned agent tab')
          if ((await browser.labStatus()).tabId !== tabId || (await readScale()) !== scale) throw new Error('User page controls changed the assigned agent tab')
          if (shown.keyboardSmoke) {
            await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Reset zoom shortcut', keepPageFocus: true })
            await waitFor(async () => (await active())?.zoomPercent === 100 && (await readScale('/other')) === otherScale,
              'The reset shortcut did not restore the second tab zoom')
          }
        } finally { await browser.stopLabTask() }
        if ((await agent).tabId !== tabId) throw new Error('The fixture agent lost its tab assignment')
        acted = { nativeFind: true, nativeFindShortcut: shown.keyboardSmoke, websiteZoom: true, pageControlIsolation: true }
      } else if (scenario === 'annotation') {
        const browser = window.hydraDesktop.browser
        const annotations = []
        let selecting = null
        const stopAnnotations = browser.onAnnotation(result => annotations.push(result))
        const stopStatus = browser.onLabAnnotation(tabId => { selecting = tabId })
        try {
          const tabId = await waitFor(async () => {
            const { activeTabId, tabs } = await browser.labTabs()
            return tabs.find(tab => tab.id === activeTabId && tab.url === fixture && !tab.loading)?.id
          }, 'The annotation fixture did not finish loading')
          const session = 'annotation-fixture-session'
          await browser.setLabAnnotationSession(session)
          const use = async (menu, policy, decision, image) => {
            await browser.configure({ annotationScreenshots: policy })
            if (menu !== 'Quick annotate') {
              await browser.toggleLabAnnotation(tabId)
              await waitFor(async () => selecting === tabId, 'The CEF annotation picker did not start')
            }
            const before = annotations.length
            await invoke('hydra-desktop:smoke-browser-agent', { menu, decision })
            const result = await waitFor(async () => annotations[before], `CEF did not publish ${menu} with ${policy}`)
            if (result.sessionId !== session || result.url !== new URL('/fixture', fixture).href || result.title !== 'Annotation fixture') {
              throw new Error('CEF annotation lost its session, title, or sanitized URL')
            }
            if (menu === 'Pick region') {
              if (result.kind !== 'browser-region' || result.rect.width < 10 || result.rect.height < 10) throw new Error('CEF did not capture the dragged region')
            } else if (result.kind !== 'browser-element' || !result.preview.startsWith('<button>') || !result.preview.includes('Select this fixture element')) {
              throw new Error('CEF did not capture the fixture button')
            }
            if (image ? !result.screenshot?.data.startsWith('iVBOR') : result.screenshot !== undefined) throw new Error('CEF ignored the annotation screenshot policy')
            if (image && menu === 'Quick annotate') {
              const bytes = Uint8Array.from(atob(result.screenshot.data), char => char.charCodeAt(0))
              const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }))
              try {
                const canvas = document.createElement('canvas')
                canvas.width = bitmap.width
                canvas.height = bitmap.height
                const context = canvas.getContext('2d')
                context.drawImage(bitmap, 0, 0)
                const [r, g, b] = context.getImageData(Math.floor(bitmap.width / 4), Math.floor(bitmap.height / 4), 1, 1).data
                if (b < 235 || r > 205 || g > 225) {
                  const samples = [0.05, 0.25, 0.5, 0.75, 0.95].map(y => [0.05, 0.25, 0.5, 0.75, 0.95].map(x =>
                    [...context.getImageData(Math.floor(x * bitmap.width), Math.floor(y * bitmap.height), 1, 1).data].slice(0, 3)))
                  throw new Error(`CEF captured a different area than the zoomed fixture button. Clip ${JSON.stringify(result.rect)}, bitmap ${bitmap.width}x${bitmap.height}, samples ${JSON.stringify(samples)}`)
                }
              } finally { bitmap.close() }
            }
            await waitFor(async () => selecting === null, 'CEF did not release annotation mode')
            if (!(await browser.labTabs()).tabs.some(tab => tab.id === tabId && tab.url === fixture)) {
              throw new Error('Annotation clicked through to the website')
            }
          }
          for (let step = 0; step < 5; step++) await browser.zoomLabPage(tabId, 'in')
          await use('Quick annotate', 'include', undefined, true)
          await browser.zoomLabPage(tabId, 'reset')
          await use('Quick annotate', 'never', undefined, false)
          await use('Pick element', 'include', undefined, true)
          await use('Pick region', 'ask', 'Cancel', false)
          await use('Pick region', 'ask', 'OK', true)
          await browser.toggleLabAnnotation(tabId)
          await waitFor(async () => selecting === tabId, 'The CEF annotation picker did not start for the session change')
          const before = annotations.length
          await browser.setLabAnnotationSession('changed-annotation-session')
          await waitFor(async () => selecting === null, 'Changing chat did not cancel annotation mode')
          await invoke('hydra-desktop:smoke-browser-agent', { menu: 'Pick element' })
          await waitFor(async () => (await browser.labTabs()).tabs.some(tab => tab.id === tabId && tab.url.endsWith('#unexpected-click')),
            'CEF did not return pointer control after the chat changed')
          if (annotations.length !== before) throw new Error('CEF delivered a canceled annotation to a different session')
          acted = { annotationPolicies: true, quickAnnotation: true, regionAnnotation: true, annotationSessionIsolation: true }
        } finally {
          stopAnnotations()
          stopStatus()
          await browser.setLabAnnotationSession(null)
        }
      } else acted = await invoke('hydra-desktop:smoke-browser-agent')
    }
    finally { clearInterval(setupDialogs) }
    if (acted.autofill) {
      const browser = window.hydraDesktop.browser
      if (!(await browser.autofillStatus()).available) throw new Error('The renderer could not reach secure Autofill')
      if ((await browser.autofillListLogins()).length || (await browser.autofillListContacts()).length) {
        throw new Error('The renderer returned removed Autofill entries')
      }
    }
    if (acted.sitePermissions) {
      await openBrowserSettings()
      const edit = await waitFor(async () => findButton(document.querySelector('[aria-labelledby="settings-browser-title"]'), 'Edit'),
        'The saved site permission is missing')
      edit.click()
      const select = label => [...document.querySelectorAll('[role="dialog"] label')].find(element =>
        element.firstElementChild?.textContent === label)?.querySelector('select')
      const location = await waitFor(async () => select('Location'), 'The CEF location setting is missing')
      const notifications = await waitFor(async () => select('Notifications'), 'The CEF notification setting is missing')
      if (location.value !== 'block' || notifications.value !== 'default') throw new Error('CEF site settings did not load')
      location.value = 'default'
      location.dispatchEvent(new Event('change', { bubbles: true }))
      const save = await waitFor(async () => findButton(location.closest('[role="dialog"]'), 'Save'), 'The site settings editor has no Save button')
      save.click()
      await waitFor(async () => (await window.hydraDesktop.browser.sites()).some(site =>
        site.origin === new URL(fixture).origin && site.geolocation === 'default'), 'The renderer did not save the new location policy')
      dismissSetupDialog()
    }
    if (acted.consoleAndNetwork === true) {
      if (await window.hydraDesktop.browser.confirmFullCdpAccess() !== false) {
        throw new Error('The CEF backend accepted Full CDP confirmation')
      }
      const response = await fetch('/api/settings.update', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ type: 'client-request', rpcId: crypto.randomUUID(), method: 'settings.update',
          payload: { ns: 'browser-electron', patch: { fullCdpAccess: true } } }),
      })
      if (!response.ok || (await response.json()).result?.ok !== true) throw new Error('The fixture Full CDP preference was not saved')
      await openBrowserSettings()
      await waitFor(async () => {
        const section = document.querySelector('[aria-labelledby="settings-browser-title"]')
        const toggle = [...(section?.querySelectorAll('button[role="switch"]') ?? [])].find(button =>
          button.getAttribute('aria-label') === 'Enable full CDP access' ||
          document.getElementById(button.getAttribute('aria-labelledby'))?.textContent === 'Enable full CDP access')
        return toggle?.disabled && toggle.getAttribute('aria-checked') === 'false'
          && section.textContent.includes('Full CDP access is unavailable with this Browser configuration.')
      }, 'Browser settings did not show the saved Full CDP preference as inactive')
      dismissSetupDialog()
      acted.fullCdpUnavailable = true
    }
    if (acted.saveAsOpenAtShutdown) {
      window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-browser-result', ok: true, evidence: { ...acted, ...shown } }))
      return
    }
    if (acted.userTabId !== undefined) {
      const browser = window.hydraDesktop.browser
      const selected = async (url) => {
        const tabs = await browser.labTabs()
        return tabs.activeTabId === acted.userTabId && tabs.tabs.some(tab => tab.id === acted.userTabId && tab.url === url && !tab.loading)
      }
      if (acted.agentDialogs) {
        const promptPage = new URL('/user-prompt', fixture).href
        await browser.openUrl(promptPage)
        const pageDialog = await waitFor(async () => [...document.querySelectorAll('form[role="dialog"]')]
          .find(dialog => dialog.textContent.includes('Enter the native fixture response')), 'The CEF page prompt did not open in the Browser panel')
        const promptInput = pageDialog.querySelector('[aria-label="Page response"]')
        if (promptInput?.value !== 'fixture default') throw new Error('The CEF page prompt lost its default response')
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(promptInput, 'manual response')
        promptInput.dispatchEvent(new Event('input', { bubbles: true }))
        await new Promise(resolve => requestAnimationFrame(resolve))
        pageDialog.requestSubmit()
        await waitFor(() => selected(`${promptPage}#prompt-accepted`), 'The website did not receive the Browser panel prompt response')
        acted.userDialog = true
      } else if (!acted.manualFilePicker) {
        const third = new URL('/third', fixture).href
        const other = new URL('/other', fixture).href
        const visited = await browser.openUrl(third)
        if (visited.tabId !== acted.userTabId) throw new Error('The user address did not navigate the selected tab')
        await browser.navigateLabTab(acted.userTabId, 'back')
        await waitFor(() => selected(other), 'Browser Back did not restore the previous page of the selected tab')
        await browser.navigateLabTab(acted.userTabId, 'forward')
        await waitFor(() => selected(third), 'Browser Forward did not restore the next page of the selected tab')
        acted.historyNavigation = true
        const history = await browser.history()
        if (history[0]?.url !== third || history[1]?.url !== other) throw new Error('CEF did not record Back and Forward visits in order')
        if (history.find(entry => entry.url === other)?.title !== 'Other user tab') throw new Error('CEF history did not use the page title')
        await browser.removeHistory(history[0].id)
        if ((await browser.history()).some(entry => entry.id === history[0].id)) throw new Error('CEF did not remove the selected history entry')
        acted.profileHistory = true
      }
    }
    const dialog = document.createElement('div')
    dialog.setAttribute('role', 'dialog')
    dialog.setAttribute('aria-modal', 'true')
    await waitFor(async () => {
      dismissSetupDialog()
      return (await invoke('hydra-desktop:smoke-browser-surface')).visible
    }, 'The Browser surface was hidden before the modal test')
    document.body.append(dialog)
    try {
      await waitFor(async () => !(await invoke('hydra-desktop:smoke-browser-surface')).visible, 'The native Browser did not hide underneath a modal')
    } finally { dialog.remove() }
    let restoration
    await waitFor(async () => {
      const modal = dismissSetupDialog()
      const surface = await invoke('hydra-desktop:smoke-browser-surface').catch(error => ({ error: error.message }))
      restoration = { surface, modal }
      return surface.visible
    }, 'The native Browser did not return after the modal closed').catch(error => {
      throw new Error(`${error.message}: ${JSON.stringify(restoration)}`)
    })
    const baseline = window.devicePixelRatio
    const fittedScale = (expected, description) => waitFor(async () => {
      const layout = await readLayout()
      return Math.abs(layout.scale - expected) < 0.05 && fits(layout) && layout.scale
    }, description)
    await window.hydraDesktop.chrome.dispatch('zoom-in')
    const zoomedScale = await fittedScale(baseline * 1.2, 'Browser panel did not fit after Desktop Zoom In')
    await window.hydraDesktop.chrome.dispatch('reset-zoom')
    const deviceScale = await fittedScale(baseline, 'Browser panel did not fit after Desktop Actual Size')
    window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-browser-result', ok: true, evidence: { ...acted, ...shown, modalHidesSurface: true, zoomReset: true, deviceScale, zoomedScale } }))
  } catch (error) {
    window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-browser-result', ok: false, error: error.message }))
  }
})()
