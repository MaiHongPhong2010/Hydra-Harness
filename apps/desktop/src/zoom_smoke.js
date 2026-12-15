(async (snapshot, variant, webkitGtk) => {
  const mark = (outcome, detail = '') => {
    location.replace('/?' + new URLSearchParams({ 'zoom-smoke': outcome, detail }))
  }
  const pause = ms => new Promise(resolve => setTimeout(resolve, ms))
  const until = async (label, check) => {
    for (let attempt = 0; attempt < 200; attempt++) {
      const result = await check()
      if (result) return result
      await pause(25)
    }
    throw new Error(`${label} (${innerWidth}×${innerHeight}, DPR ${devicePixelRatio})`)
  }
  const control = label => document.querySelector(`button[aria-label="${label}"]`)
  const dismissSetup = () => {
    const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
    if (!dialog) return true
    ;[...dialog.querySelectorAll('button')].find(button =>
      ['Continue', 'Close'].some(label => button.textContent.trim() === label || button.getAttribute('aria-label') === label))?.click()
    return false
  }
  const key = name => { document.title = 'hydra zoom smoke: ' + name }
  const settings = () => [...document.querySelectorAll('[role="dialog"]')].find(dialog =>
    (dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent) === 'Settings')
  const testMenus = async () => {
    await until('provider setup opened on the empty profile', () => {
      if (settings()) return true
      dismissSetup()
      return false
    })
    await until('provider setup dismissed', dismissSetup)
    const source = document.createElement('input')
    const destination = document.createElement('input')
    source.style.cssText = 'position:fixed;z-index:10000;left:350px;top:150px'
    destination.style.cssText = 'position:fixed;z-index:10000;left:350px;top:185px'
    document.body.append(source, destination)
    source.value = 'menu text'
    const focusInput = async input => {
      const { left, top, width, height } = input.getBoundingClientRect()
      let clicked = false
      input.addEventListener('click', event => { clicked = event.isTrusted }, { once: true })
      document.title = `hydra zoom click ${Math.round(left + width / 2)},${Math.round(top + height / 2)}`
      await until('physical click focused the shell input', () => clicked && document.activeElement === input)
    }
    await focusInput(source)
    source.setSelectionRange(source.value.length, source.value.length)
    key('EditText')
    await until('typed into focused input', () => source.value === 'menu textx')
    key('MenuUndo')
    await until('Edit → Undo', () => source.value === 'menu text')
    key('MenuRedo')
    await until('Edit → Redo', () => source.value === 'menu textx')
    key('MenuSelectAll')
    await until('Edit → Select All', () => source.selectionStart === 0 && source.selectionEnd === source.value.length)
    let copied = false
    source.addEventListener('copy', () => { copied = true }, { once: true })
    key('MenuCopy')
    await until('Edit → Copy emitted the clipboard event', () => copied)
    await focusInput(destination)
    key('MenuPasteCopy')
    await until('Edit → Copy and Paste', () => destination.value === 'menu textx')
    await focusInput(source)
    source.setSelectionRange(source.value.length - 1, source.value.length)
    key('MenuCut')
    await until('Edit → Cut', () => source.value === 'menu text')
    await focusInput(destination)
    destination.setSelectionRange(destination.value.length, destination.value.length)
    key('MenuPasteCut')
    await until('Edit → Paste the cut text', () => destination.value === 'menu textxx')
    destination.select()
    key('MenuDelete')
    await until('Edit → Delete', () => destination.value === '')
    if (source.value !== 'menu text') throw new Error('Edit affected an unfocused input')
    source.remove()
    destination.remove()

    const closeSettings = dialog => [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === 'Close').click()
    key('MenuSettings')
    const dialog = await until('Edit → Settings', settings)
    closeSettings(dialog)
    await until('Settings dismissed', () => !settings())
    key('MenuBrowser')
    await until('View → Browser', () => document.querySelector('[data-panel-kind="browser"]:not([hidden])'))
    key('MenuFiles')
    await until('View → Open Files', () => document.querySelector('[data-panel-kind="files"]:not([hidden])'))
    key('MenuTerminal')
    await until('View → Open Terminal', () => control('Toggle bottom terminal')?.getAttribute('aria-pressed') === 'true'
      && document.querySelector('[aria-label="Bottom terminal tabs"] [role="tab"][aria-selected="true"]'))
    key('BrowserKey')
    await until('Ctrl+Shift+B selected Browser', () => document.querySelector('[data-panel-kind="browser"]:not([hidden])'))
    key('FilesKey')
    await until('Ctrl+P selected Files', () => document.querySelector('[data-panel-kind="files"]:not([hidden])'))
    key('TerminalKey')
    await until('Ctrl+backtick opened another bottom terminal', () =>
      document.querySelectorAll('[aria-label="Bottom terminal tabs"] [role="tab"]').length === 2)
    key('SettingsKey')
    const keyboardSettings = await until('Ctrl+, opened Settings', settings)
    ;[...keyboardSettings.querySelectorAll('button')].find(button => button.textContent.trim() === 'General').click()
    const placement = await until('terminal placement setting', () => [...keyboardSettings.querySelectorAll('label[for]')]
      .find(label => label.textContent === 'Default terminal location')?.control)
    placement.value = 'right'
    placement.dispatchEvent(new Event('change', { bubbles: true }))
    await until('right placement saved', () => placement.value === 'right' && !placement.disabled)
    closeSettings(keyboardSettings)
    await until('Settings closed', () => !settings())
    key('MenuRightTerminal')
    await until('View → Open Terminal honored right placement', () =>
      document.querySelector('[aria-label="Right panel"] [data-panel-kind="terminal"]:not([hidden])'))
  }
  try {
    const shell = await until('desktop layout did not mount', () => document.querySelector('[data-desktop-shell]'))
    if (variant === 'menus') {
      await testMenus()
      mark('ok')
      return
    }
    await until('setup dialogs dismissed', dismissSetup)
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
    const baseWidth = innerWidth
    const baseDpr = devicePixelRatio
    const scale = () => Math.round(100 * baseWidth / innerWidth)
    const expected = Array.from(snapshot.matchAll(/^(Ctrl\+[^:]+): (\d+)%$/gm))
    if (expected.length !== 8) throw new Error('expected eight legacy shortcut cases')
    const nativeAction = new Map([
      ['Ctrl+=', 'zoom-in'], ['Ctrl+Shift+=', 'zoom-in'], ['Ctrl+-', 'zoom-out'], ['Ctrl+0', 'zoom-reset'],
    ])
    for (const [, keys, percent] of expected) {
      const before = scale()
      if (variant === 'native-zoom') {
        const action = nativeAction.get(keys)
        if (action !== undefined) document.title = 'hydra native zoom ' + action
      } else key(keys)
      if (before === Number(percent)) {
        await pause(400)
      } else {
        for (let attempt = 0; attempt < 200 && scale() !== Number(percent); attempt++) await pause(25)
      }
      if (scale() !== Number(percent)) throw new Error(keys + ' yielded ' + scale() + '%, expected ' + percent + '%')
    }
    if (variant === 'native-zoom') {
      mark('ok')
      return
    }
    const panel = document.querySelector('[aria-label="Right panel"]')
    const bar = document.querySelector('[data-desktop-panel-controls]')
    const review = () => panel?.querySelector('[aria-label="Open panel"] [aria-label="Review"]')
    control('Toggle right panel').click()
    ;(await until('Review option', review)).click()
    const geometries = [[1000, 700], [1366, 768], [1440, 900], [1920, 1080]]
    const levels = [0.67, 0.8, 1, 1.25, 1.5, 2]
    const geometry = async (width, height, zoom) => {
      document.title = `hydra zoom geometry ${width},${height},${zoom}`
      await until(`native geometry ${width}×${height} at ${zoom}`, () => {
        const heightDifference = height - innerHeight * zoom
        // WebKitGTK page zoom changes CSS viewport dimensions while retaining the screen DPR.
        const expectedDprScale = webkitGtk ? 1 : zoom
        return Math.abs(devicePixelRatio / baseDpr - expectedDprScale) < 0.02 && Math.abs(innerWidth * zoom - width) < 4
          && heightDifference >= -3 && heightDifference < 65
      })
    }
    for (const [width, height] of geometries) {
      for (const zoom of levels) {
        await geometry(width, height, zoom)
        for (const expanded of [false, true]) {
          if (expanded) control('Expand right panel').click()
          await until(`Review layout at ${width}×${height}, ${zoom}, expanded ${expanded}`, () => {
            if (panel?.hidden || (control('Expand right panel')?.getAttribute('aria-pressed') === 'true') !== expanded) return false
            const bounds = bar.getBoundingClientRect()
            const pane = panel.getBoundingClientRect()
            const option = review()?.getBoundingClientRect()
            return [...bar.querySelectorAll('button')].every(button => {
              const rect = button.getBoundingClientRect()
              return rect.width >= 24 && rect.left >= 0 && rect.right <= innerWidth
                && rect.top >= bounds.top && rect.bottom <= bounds.bottom
            }) && option?.width >= 24 && option.top >= bounds.bottom
              && option.left >= pane.left && option.right <= pane.right
          })
          if (expanded) control('Expand right panel').click()
        }
      }
    }
    const layout = `Titlebar and Review: ${geometries.length} window sizes, ${levels.length} zoom levels, normal and expanded panels`
    if (snapshot.trimEnd().split('\n').at(-1) !== layout) throw new Error('Review geometry did not match the legacy snapshot')
    console.info(layout)
    if (variant === '1') {
      await geometry(1440, 900, 1)
      control('Toggle right panel').click()
      await until('right panel closed', () => panel.hidden)
      const sidebar = shell.firstElementChild
      await until('sidebar expanded', () => !sidebar.hasAttribute('data-sidebar-collapsed'))
      key('SidebarClose')
      await until('Ctrl+B collapsed the sidebar', () => sidebar.hasAttribute('data-sidebar-collapsed'))
      key('SidebarOpen')
      await until('Ctrl+B expanded the sidebar', () => !sidebar.hasAttribute('data-sidebar-collapsed'))
      const bottomOpen = () => control('Toggle bottom terminal')?.getAttribute('aria-pressed') === 'true'
      key('BottomOpen')
      await until('Ctrl+J opened the bottom panel', bottomOpen)
      key('BottomClose')
      await until('Ctrl+J closed the bottom panel', () => !bottomOpen())
      const countTasks = async () => {
        const response = await fetch('/api/workspace.list', {
          method: 'POST', headers: { 'content-type': 'application/json' },
          body: JSON.stringify({ type: 'client-request', rpcId: 'window-smoke', method: 'workspace.list', payload: {} }),
        })
        const reply = await response.json()
        if (!response.ok || !reply.result.ok) throw new Error('workspace.list failed')
        return reply.result.value.items.filter(workspace => workspace.kind === 'task').length
      }
      key('FullScreenEnter')
      await until('F11 entered fullscreen', () => innerWidth >= screen.width - 2 && innerHeight >= screen.height - 60)
      key('FullScreenExit')
      await until('F11 restored the window', () => Math.abs(innerWidth - 1440) < 4 && innerHeight < screen.height - 60)
      const tasks = await countTasks()
      key('NewChat')
      await until('Ctrl+N created one chat', async () => await countTasks() === tasks + 1)
    }
    mark('ok')
  } catch (error) {
    mark('error', String(error.message ?? error))
  }
})
