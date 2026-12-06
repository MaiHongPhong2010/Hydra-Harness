void (async () => {
  try {
    async function wait(check, message) {
      const deadline = performance.now() + 10_000
      while (performance.now() < deadline) {
        const value = await check()
        if (value) return value
        await new Promise(resolve => setTimeout(resolve, 80))
      }
      throw new Error(message)
    }
    await wait(() => document.getElementById('root')?.firstElementChild, 'The primary renderer did not mount')
    const preferences = window.hydraDesktop.preferences
    const status = await preferences.status()
    if (!status.startup.available || status.shells.length === 0) throw new Error('Windows native preferences are unavailable')
    const rejectedPreference = await preferences.configure({ popoutHotkey: 'Ctrl+Tab' }).then(() => false, () => true)
    if (!rejectedPreference) throw new Error('An unsupported global shortcut was accepted')
    const hotkey = 'Ctrl+Shift+Alt+F22'
    try {
      const applied = await preferences.configure({ terminalShell: status.shells[0].value, popoutHotkey: hotkey, popoutStandalone: true })
      if (applied.popoutHotkey !== hotkey || !applied.popoutStandalone) throw new Error('The global shortcut was not registered')
      const muted = await preferences.notify({ id: 'native-smoke', sessionId: 'native-smoke', title: 'Hydra', body: 'Smoke', silent: true, kind: 'completion', completionPolicy: 'never' })
      if (muted.delivered || muted.reason !== 'Completion policy') throw new Error('Native notification ignored the completion policy')
    } finally { await preferences.configure({ ...status.preferences, popoutHotkey: '' }) }
    const terminal = window.hydraDesktop.terminal
    await terminal.start('right', { cols: 80, rows: 24 })
    const active = await wait(async () => (await terminal.list()).find(item => item.id === 'right' && Number.isSafeInteger(item.pid) && item.pid > 0), 'The primary terminal did not start')
    const method = 'session.create'
    const rpcId = crypto.randomUUID()
    const response = await fetch(`/api/${method}`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', method, rpcId, payload: { projectless: true } }),
    })
    const reply = await response.json()
    const { sessionId } = reply.result?.value ?? {}
    if (reply.rpcId !== rpcId || typeof sessionId !== 'string') throw new Error('The Host did not create a smoke session')
    localStorage.setItem('hydra-native-window-smoke', JSON.stringify({ sessionId, primaryPid: active.pid }))
    const rejected = await window.hydraDesktop.openSessionWindow('').then(() => false, error => error.message.includes('Invalid session'))
    if (!rejected) throw new Error('An empty session id was accepted')
    await window.hydraDesktop.openSessionWindow(sessionId)
    const afterOpen = await nativeTransport.ipcRenderer.invoke('hydra-desktop:smoke-window-state')
    if (afterOpen.count !== 2) throw new Error('The session window did not open alongside the primary window')
    await wait(() => JSON.parse(localStorage.getItem('hydra-native-window-smoke'))?.popoutPid, 'The session window terminal did not start')
    await window.hydraDesktop.chrome.dispatch('close')
  } catch (error) {
    window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-windows-result', ok: false, error: error.message }))
  }
})()
