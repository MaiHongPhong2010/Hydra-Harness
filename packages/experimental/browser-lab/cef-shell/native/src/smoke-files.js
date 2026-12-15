void (async () => {
  let workspaceId
  let stopListening
  let outcome = { ok: true }
  async function rpc(method, payload) {
    const rpcId = crypto.randomUUID()
    const response = await fetch(`/api/${method}`, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', method, rpcId, payload }),
    })
    const message = await response.json()
    if (message.rpcId !== rpcId || message.result?.ok !== true) throw new Error(`${method} failed`)
    return message.result.value
  }
  try {
    const deadline = performance.now() + 8_000
    while (!document.getElementById('root')?.firstElementChild) {
      if (performance.now() >= deadline) throw new Error('The Hydra renderer did not mount')
      await new Promise(resolve => setTimeout(resolve, 80))
    }
    const root = await nativeTransport.ipcRenderer.invoke('hydra-desktop:smoke-fixture-root')
    workspaceId = (await rpc('workspace.create', { path: root })).workspace.workspaceId
    const files = window.hydraDesktop.files
    const workspace = await files.root(workspaceId)
    const entry = await files.create(workspace, 'fixture.txt', 'file', workspaceId)
    const before = await files.read(entry.path, workspaceId)
    await files.save(entry.path, 'Hydra Rust Desktop\n', before.version, workspaceId)
    if ((await files.read(entry.path, workspaceId)).content !== 'Hydra Rust Desktop\n') throw new Error('Saved content differs')
    const list = await files.list(workspace, workspaceId)
    if (!list.some(item => item.name === 'fixture.txt')) throw new Error('Saved file is missing from the workspace')
    const parent = root.replace(/[/\\][^/\\]+$/u, '')
    const outsideRejected = await files.list(parent, workspaceId).then(() => false, error => error.message.includes('outside'))
    if (!outsideRejected) throw new Error('Workspace access crossed its root')
    await files.delete(entry.path, workspaceId)
    const terminal = window.hydraDesktop.terminal
    const output = new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('Terminal did not return the fixture marker')), 15_000)
      let transcript = ''
      stopListening = terminal.onEvent('right', event => {
        if (event.type === 'exit') { clearTimeout(timeout); reject(new Error('Terminal exited before returning the marker')) }
        if (event.type !== 'data') return
        transcript = (transcript + event.data).slice(-4096)
        if (transcript.includes('HYDRA_NATIVE_PTY')) { clearTimeout(timeout); resolve() }
      })
    })
    void output.catch(() => {})
    try {
      await terminal.start('right', { cols: 80, rows: 24 }, workspaceId, workspace)
      const windows = /Windows/.test(navigator.userAgent)
      terminal.write('right', windows ? "Write-Output ('HYDRA_NATIVE_' + 'PTY')\r" : "printf '%s%s\\n' HYDRA_NATIVE_ PTY\n")
      await output
      if (!(await terminal.list()).some(item => item.id === 'right')) throw new Error('Started terminal is missing')
    } finally {
      stopListening?.()
      await terminal.stop('right')
    }
    if ((await terminal.list()).some(item => item.id === 'right')) throw new Error('Stopped terminal is still listed')
  } catch (error) {
    outcome = { ok: false, error: error.message }
  } finally {
    if (workspaceId !== undefined) {
      try { await rpc('workspace.delete', { workspaceId }) }
      catch (error) { if (outcome.ok) outcome = { ok: false, error: error.message } }
    }
    window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:smoke-files', ...outcome }))
  }
})()
