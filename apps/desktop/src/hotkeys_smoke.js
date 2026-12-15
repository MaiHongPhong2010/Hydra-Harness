(async (root, trigger, reopening) => {
  const mark = (outcome, name, values = []) => {
    const query = new URLSearchParams({ 'hotkeys-smoke': outcome })
    for (const value of values) query.append(name, value)
    location.replace('/?' + query)
  }
  const require = (condition, message) => { if (!condition) throw new Error(message) }
  const pause = (ms = 50) => new Promise(resolve => setTimeout(resolve, ms))
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 200; attempt++) {
      const value = await probe()
      if (value) return value
      await pause()
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload = {}) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'desktop-hotkeys', method, payload }),
    })
    const { result } = await response.json()
    require(response.ok && result.ok, method + ' failed: ' + result.error?.message)
    return result.value
  }
  const sessions = async () => (await rpc('session.list')).items
  const prefs = async () => (await rpc('settings.describe')).namespaces.find(item => item.ns === 'desktop-ui').value
  const dialog = title => [...document.querySelectorAll('[role="dialog"]')].find(node =>
    (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === title)
  const button = (scope, text) => [...scope?.querySelectorAll('button') ?? []]
    .find(node => !node.disabled && node.textContent.trim() === text)
  const control = label => [...dialog('Settings')?.querySelectorAll('label[for]') ?? []]
    .find(node => node.textContent === label)?.control
  const type = (field, text) => {
    field.focus()
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, text)
    field.dispatchEvent(new Event('input', { bubbles: true }))
    field.blur()
  }
  const stage = name => { document.title = 'hydra hotkeys smoke: ' + name }
  const native = window.hydraNativeSettings
  const chord = 'Ctrl+Alt+J'
  try {
    if (root === null) {
      const registered = 'CommandOrControl+Alt+Shift+F8'
      await native.configure({ popoutHotkey: registered })
      const rejected = await native.configure({ popoutHotkey: 'F8', popoutStandalone: true })
        .then(() => false, () => true)
      require(rejected, 'a bare key was accepted as a global shortcut')
      const status = await native.status()
      require(status.popoutTrigger === trigger && status.preferences.popoutHotkey === registered
        && !status.preferences.popoutStandalone, 'registration did not preserve the accepted shortcut')
      await native.configure({ popoutHotkey: '' })
      require((await native.status()).popoutTrigger === null, 'global shortcut stayed active after clearing')
      mark('ok')
      return
    }
    if (reopening) {
      const stored = await prefs()
      require(stored.popoutHotkey === chord && stored.popoutStandalone, 'hotkey preferences changed across restart')
      await until('native restoration', async () => {
        const status = await native.status()
        return status.preferences.popoutStandalone && status.popoutTrigger === trigger
      })
      mark('ok')
      return
    }
    const current = new URL(location.href).searchParams
    if (!current.has('hotkeys-smoke')) {
      const { workspaceId } = await rpc('workspace.create', { path: root })
      const { sessionId } = await rpc('session.create', { workspaceId })
      mark('fixture', 'session', [sessionId])
      return
    }
    const selected = document.querySelector.bind(document, 'button[aria-label="Choose workspace"]')
    const target = (await rpc('workspace.list')).items.find(item => item.path === root)
    require(target, 'fixture workspace was not registered')
    await until('workspace picker', () => {
      const notice = dialog('Internal Testing Notice')
      if (notice) {
        button(notice, 'Continue')?.click()
        return false
      }
      return selected()
    })
    if (selected().textContent.trim() !== target.title) {
      selected().click()
      ;(await until('fixture workspace choice', () => [...document.querySelectorAll('button[role="menuitem"]')]
        .find(item => item.textContent.trim() === target.title))).click()
      await until('selected workspace', () => selected()?.textContent.trim() === target.title)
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
    ;(await until('General settings', () => button(dialog('Settings'), 'General'))).click()
    const hotkey = await until('hotkey field', () => {
      const field = control('Popout Window hotkey')
      return field instanceof HTMLInputElement && !field.disabled && field
    })
    type(hotkey, chord)
    await until('hotkey saved and active', async () => (await prefs()).popoutHotkey === chord
      && (await native.status()).popoutTrigger === trigger)
    await until('actual shortcut shown in Settings', () => dialog('Settings').textContent.includes('Active shortcut ' + trigger))
    try {
      await native.configure({ popoutHotkey: 'Ctrl+Alt+K', popoutStandalone: true })
      throw new Error('competing shortcut was accepted')
    } catch (error) {
      require(/register|accepted|assign/i.test(String(error)) && error.message !== 'competing shortcut was accepted',
        'unexpected registration error: ' + error)
    }
    const status = await native.status()
    require(status.popoutTrigger === trigger && !status.preferences.popoutStandalone,
      'rejected registration changed the active shortcut or chat location')
    const before = new Set((await sessions()).map(item => item.sessionId))
    stage('workspace')
    const workspace = await until('pop-out session', async () => (await sessions())
      .find(item => !before.has(item.sessionId)))
    require(workspace.cwd === root, 'global hotkey ignored the selected workspace')
    before.add(workspace.sessionId)

    const standalone = await until('standalone control', () => control('Default to standalone chat'))
    standalone.click()
    await until('standalone mode saved', async () => (await prefs()).popoutStandalone === true
      && (await native.status()).preferences.popoutStandalone)
    stage('standalone')
    const task = await until('pop-out session in a task folder', async () => {
      const { items } = await rpc('workspace.list')
      return (await sessions()).find(session =>
        !before.has(session.sessionId) && items.some(item => item.kind === 'task' && item.path === session.cwd))
    })
    before.add(task.sessionId)

    type(hotkey, '')
    await until('disabled hotkey saved', async () => (await prefs()).popoutHotkey === ''
      && (await native.status()).popoutTrigger === null)
    stage('disabled')
    await pause(750)
    require((await sessions()).every(item => before.has(item.sessionId)), 'a disabled shortcut created a chat')
    type(hotkey, chord)
    await until('active hotkey saved for restart', async () => (await prefs()).popoutHotkey === chord
      && (await native.status()).popoutTrigger === trigger)
    mark('ok', 'opened', [workspace.sessionId, task.sessionId].sort())
  } catch (error) {
    mark('error', 'detail', [String(error.message ?? error)])
  }
})
