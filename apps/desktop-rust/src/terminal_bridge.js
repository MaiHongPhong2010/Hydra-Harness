const invoke = (command, args) => window.__TAURI_INTERNALS__.invoke(command, args)
const listeners = new Map()
const active = new Map()
const queue = new Map()
const dispatch = (id, event) => { for (const fn of listeners.get(id) ?? []) fn(event) }
const submit = (id, operation) => {
  const current = (queue.get(id) ?? Promise.resolve()).catch(() => {}).then(operation)
  queue.set(id, current)
  const clear = () => { if (queue.get(id) === current) queue.delete(id) }
  void current.then(clear, clear)
  return current
}
function pump(id, run) {
  return submit(id, async () => {
    if (active.get(id) !== run) return
    try {
      const result = await invoke('terminal_read', { terminalId: id })
      const data = run.decoder.decode(Uint8Array.from(result.bytes), { stream: !result.exited })
      if (data) dispatch(id, { type: 'data', data })
      if (result.exited) {
        active.delete(id)
        dispatch(id, { type: 'exit', code: result.code })
        return
      }
      setTimeout(() => { void pump(id, run) }, result.bytes.length ? 0 : 50)
    } catch (error) {
      active.delete(id)
      dispatch(id, { type: 'data', data: '\r\nTerminal connection failed: ' + String(error) + '\r\n' })
      dispatch(id, { type: 'exit', code: null })
    }
  })
}
Object.defineProperty(window, 'hydraTerminal', { value: Object.freeze({
  start: (id, size, workspaceId, cwd) => submit(id, async () => {
    const state = await invoke('terminal_start', { terminalId: id, size, workspaceId, cwd })
    if (state.running && (state.created || !active.has(id))) {
      const run = { decoder: new TextDecoder() }
      active.set(id, run)
      setTimeout(() => { void pump(id, run) }, 0)
    }
    return state
  }),
  stop: id => submit(id, async () => {
    await invoke('terminal_stop', { terminalId: id })
    active.delete(id)
  }),
  write: (id, data) => { void submit(id, () => invoke('terminal_write', { terminalId: id, data })).catch(() => {}) },
  resize: (id, size) => { void submit(id, () => invoke('terminal_resize', { terminalId: id, size })).catch(() => {}) },
  list: () => invoke('terminal_list', {}),
  onEvent(id, listener) {
    if (!listeners.has(id)) listeners.set(id, new Set())
    listeners.get(id).add(listener)
    return () => {
      const set = listeners.get(id)
      set?.delete(listener)
      if (!set?.size) listeners.delete(id)
    }
  },
}) })
