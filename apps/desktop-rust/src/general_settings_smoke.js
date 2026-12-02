(async (root, reopening) => {
  let stage = 'open Settings'
  const mark = (outcome, detail, pid) => {
    const query = new URLSearchParams({ 'general-smoke': outcome })
    if (outcome === 'native-close') {
      query.set('session', detail)
      query.set('terminal-pid', String(pid))
    }
    else if (detail !== undefined) query.set('detail', stage + ': ' + detail)
    location.replace('/?' + query)
  }
  const require = (condition, message) => { if (!condition) throw new Error(message) }
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 150; attempt++) {
      const value = await probe()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload = {}) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'desktop-general-smoke', method, payload }),
    })
    const reply = await response.json()
    require(response.ok && reply.result?.ok, method + ' failed: ' + reply.result?.error?.message)
    return reply.result.value
  }
  const settings = async () => (await rpc('settings.describe')).namespaces.find(item => item.ns === 'desktop-ui')?.value
  const dialog = title => [...document.querySelectorAll('[role="dialog"]')].find(node =>
    (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === title)
  const button = (scope, text) => [...scope?.querySelectorAll('button') ?? []]
    .find(node => !node.disabled && node.textContent.trim() === text)
  const click = async text => (await until(text, () => button(dialog('Settings'), text))).click()
  const control = name => [...dialog('Settings')?.querySelectorAll('label[for]') ?? []]
    .find(label => label.textContent === name)?.control
  const select = async (name, value) => {
    const field = await until(name, () => {
      const element = control(name)
      return element instanceof HTMLSelectElement && !element.disabled && element
    })
    field.value = value
    field.dispatchEvent(new Event('change', { bubbles: true }))
  }
  const native = window.hydraNativeSettings
  const gtkDark = () => window.__TAURI_INTERNALS__.invoke('native_preferences', { request: { kind: 'appearance' } })
  const scheme = value => document.documentElement.style.colorScheme === value
    && document.body.hasAttribute('data-ds-dark-theme') === (value === 'dark')
  const theme = async () => (await rpc('settings.describe')).namespaces.find(item => item.ns === 'ui-theme')?.value.preference
  const chooseTheme = async label => {
    await click(label)
    await until(label + ' theme saved', async () => await theme() === label.toLowerCase()
      && button(dialog('Settings'), label)?.getAttribute('aria-pressed') === 'true')
  }
  const terminal = window.hydraTerminal
  const waitForShell = async (id, shell) => until(id + ' shell ' + shell, async () =>
    (await terminal.list()).find(process => process.id === id && process.shell === shell))
  const size = { cols: 80, rows: 24 }
  try {
    if (!reopening && !new URL(location.href).searchParams.has('general-smoke')) {
      stage = 'register fixture workspace'
      await rpc('workspace.create', { path: root })
      mark('fixture')
      return
    }
    const { items } = await rpc('workspace.list')
    const workspace = items.find(item => item.path === root)
    require(workspace !== undefined, 'fixture workspace is missing')
    if (reopening) {
      stage = 'restore saved General preferences'
      const prefs = await settings()
      require(prefs.terminalShell === '/bin/bash' && prefs.closeConfirmation === 'always' && prefs.fullView,
        'Host preferences changed after restart')
      await until('native settings adoption', async () => {
        const { preferences } = await native.status()
        return preferences.terminalShell === '/bin/bash' && preferences.closeConfirmation === 'always'
      })
      await until('restored full view', () => document.querySelector('[data-full-view="true"]'))
      require(await theme() === 'dark', 'appearance preference changed after restart')
      await until('restored dark WebView and GTK appearance', async () => scheme('dark') && await gtkDark())
      await terminal.start('term-1', size, workspace.workspaceId)
      await waitForShell('term-1', 'bash')
      await terminal.stop('term-1')
      mark('ok')
      return
    }
    await until('Settings dialog', () => {
      const notice = dialog('Internal Testing Notice')
      if (notice) {
        button(notice, 'Continue')?.click()
        return false
      }
      if (dialog('Settings')) return true
      document.querySelector('button[aria-label="Settings"]')?.click()
      return false
    })
    await click('General')
    await until('General headings', () => ['Permissions', 'General', 'Composer', 'Notifications', 'Toys']
      .every(heading => [...dialog('Settings').querySelectorAll('h2, h3')].some(node => node.textContent === heading)))

    stage = 'apply and restore Appearance'
    const prefersDark = matchMedia('(prefers-color-scheme: dark)')
    const systemWebDark = prefersDark.matches
    const systemGtkDark = await gtkDark()
    require(systemGtkDark, 'GTK did not load the fixture’s dark default')
    const colors = new Set()
    for (const label of systemGtkDark ? ['Dark', 'Light'] : ['Light', 'Dark']) {
      const dark = label === 'Dark'
      await chooseTheme(label)
      await until(label + ' WebView and GTK appearance', async () => scheme(label.toLowerCase()) && await gtkDark() === dark)
      colors.add(getComputedStyle(document.body).backgroundColor)
    }
    require(colors.size === 2, 'switching theme did not change the WebView background')
    await chooseTheme('System')
    await until('restored system appearance', async () => prefersDark.matches === systemWebDark
      && scheme(systemWebDark ? 'dark' : 'light') && await gtkDark() === systemGtkDark)
    await chooseTheme('Dark')

    stage = 'select a shell for new terminals'
    await terminal.start('term-1', size, workspace.workspaceId)
    const original = await waitForShell('term-1', 'sh')
    await native.configure({ terminalShell: '/bin/false', closeConfirmation: 'always' }).then(() => {
      throw new Error('invalid shell was accepted')
    }, () => {})
    require((await native.status()).preferences.closeConfirmation === 'never', 'rejected update modified another field')
    await select('Integrated terminal shell', '/bin/bash')
    await until('shell saved by the Host', async () => (await settings()).terminalShell === '/bin/bash')
    await terminal.start('term-1', size, workspace.workspaceId)
    require((await waitForShell('term-1', 'sh')).pid === original.pid, 'existing terminal changed process')
    let output = ''
    const stopListening = terminal.onEvent('term-2', event => {
      if (event.type === 'data') output += event.data
    })
    await terminal.start('term-2', size, workspace.workspaceId)
    await waitForShell('term-2', 'bash')
    terminal.write('term-2', 'printf "HYDRA_BASH:%s\\n" "$BASH_VERSION"\r')
    await until('Bash version from the actual PTY', () => /HYDRA_BASH:[0-9]/.test(output))
    stopListening()
    await terminal.stop('term-2')

    stage = 'save window preferences'
    await select('Confirm before closing a window', 'always')
    await until('close policy persisted', async () => (await settings()).closeConfirmation === 'always')
    const full = await until('Full view', () => control('Full view by default'))
    full.click()
    await until('Full view persisted', async () => (await settings()).fullView === true)

    stage = 'save global instructions and inspect provider settings'
    require(dialog('Settings').querySelector('[aria-label="Settings for"]') === null, 'Settings exposes a workspace target')
    await click('Personalization')
    const summary = await until('Custom instructions', () => [...dialog('Settings').querySelectorAll('summary')]
      .find(node => node.textContent.trim() === 'Custom instructions'))
    if (!summary.closest('details')?.open) summary.click()
    const input = await until('instructions editor', () => {
      const element = dialog('Settings')?.querySelector('textarea[aria-label="Custom instructions"]')
      return element && !element.disabled && element
    })
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(input, 'Desktop global instructions.\n')
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await click('Save')
    await click('Models')
    await until('global provider settings', () => ['Account-backed models', 'API keys']
      .every(heading => [...dialog('Settings').querySelectorAll('h3')].some(node => node.textContent === heading)))
    await click('Close')

    stage = 'start main-window terminal and open the separate workspace'
    const mainTerminal = 'bottom-1-1'
    await terminal.start(mainTerminal, size, workspace.workspaceId)
    const main = await waitForShell(mainTerminal, 'bash')
    let mainOutput = ''
    const unsubscribe = terminal.onEvent(mainTerminal, event => {
      if (event.type === 'data') mainOutput += event.data
    })
    terminal.write(mainTerminal, 'printf "%s%s\\n" HYDRA_MAIN_ ONLY\r')
    await until('main-window PTY output', () => mainOutput.includes('HYDRA_MAIN_ONLY\r\n'))
    unsubscribe()
    await window.hydraOpenSessionWindow('invalid/session').then(() => {
      throw new Error('invalid session ID was accepted')
    }, () => {})
    const { workspace: popout } = await rpc('workspace.create', { path: root + '/popout workspace' })
    const { sessionId } = await rpc('session.create', { workspaceId: popout.workspaceId })
    await window.hydraOpenSessionWindow(sessionId)
    mark('native-close', sessionId, main.pid)
  } catch (error) {
    mark('error', String(error.message ?? error))
  }
})
