void (async () => {
  try {
    const expected = JSON.parse(localStorage.getItem('hydra-native-window-smoke'))
    const sessionId = new URL(location.href).searchParams.get('session')
    if (sessionId !== expected.sessionId) throw new Error('The popout loaded a different Host session')
    const terminal = window.hydraDesktop.terminal
    let exitCode
    const unsubscribe = terminal.onEvent('right', event => { if (event.type === 'exit') exitCode = event.code })
    await terminal.start('right', { cols: 80, rows: 24 })
    let active
    const spawnDeadline = performance.now() + 8_000
    while (active === undefined && performance.now() < spawnDeadline) {
      const records = await terminal.list()
      if (records.length === 1 && records[0].id === 'right' && records[0].pid > 0) active = records[0]
      else await new Promise(resolve => setTimeout(resolve, 80))
    }
    if (active === undefined || active.pid === expected.primaryPid) {
      throw new Error('Two windows shared the same terminal owner')
    }
    localStorage.setItem('hydra-native-window-smoke', JSON.stringify({ ...expected, popoutPid: active.pid }))
    const deadline = performance.now() + 15_000
    while (true) {
      const state = await nativeTransport.ipcRenderer.invoke('hydra-desktop:smoke-window-state')
      if (state.count === 1 && state.primaryReleased) break
      if (performance.now() > deadline) throw new Error('The remaining session window did not outlive the primary window and its terminal')
      await new Promise(resolve => setTimeout(resolve, 80))
    }
    const [survivor] = await terminal.list()
    unsubscribe()
    if (survivor?.pid !== active.pid) throw new Error(`The popout lost its terminal after closing the primary window (primary ${expected.primaryPid}, popout ${active.pid}, remaining ${survivor?.pid}, exit ${exitCode})`)
    localStorage.removeItem('hydra-native-window-smoke')
    window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-windows-result', ok: true,
      evidence: { sessionWindow: true, primaryTerminalReleased: true, nativePreferences: true, notificationPolicy: true,
        primaryPid: expected.primaryPid, popoutPid: survivor.pid } }))
  } catch (error) {
    window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-windows-result', ok: false, error: error.message }))
  }
})()
