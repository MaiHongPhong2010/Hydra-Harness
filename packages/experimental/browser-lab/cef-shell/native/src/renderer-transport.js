const requests = new Map()
const listeners = new Map()
const post = value => window.ipc.postMessage(JSON.stringify(value))

Object.defineProperty(window, 'hydraDesktopReceive', {
  value(message) {
    if (typeof message.requestId === 'string') {
      const request = requests.get(message.requestId)
      if (request === undefined) return
      requests.delete(message.requestId)
      clearTimeout(request.timeout)
      if (typeof message.error === 'string') request.reject(new Error(message.error))
      else request.resolve(message.value)
    } else if (typeof message.event === 'string') {
      for (const listener of listeners.get(message.event) ?? []) listener(undefined, message.value)
    }
  },
})

const nativeTransport = {
  contextBridge: {
    exposeInMainWorld(name, value) { Object.defineProperty(window, name, { value }) },
  },
  ipcRenderer: {
    invoke(channel, payload) {
      return new Promise((resolve, reject) => {
        const requestId = crypto.randomUUID()
        const timeout = setTimeout(() => {
          requests.delete(requestId)
          reject(new Error(`Desktop did not reply to ${channel}`))
        }, 30000)
        requests.set(requestId, { resolve, reject, timeout })
        post({ channel, payload, requestId })
      })
    },
    send(channel, payload) {
      if (channel === 'hydra-desktop:browser-bounds') payload = { ...payload, deviceScale: window.devicePixelRatio }
      post({ channel, payload })
    },
    on(channel, listener) {
      if (!listeners.has(channel)) listeners.set(channel, new Set())
      listeners.get(channel).add(listener)
    },
    removeListener(channel, listener) { listeners.get(channel)?.delete(listener) },
  },
}

window.addEventListener('keydown', event => {
  if (event.altKey && !event.ctrlKey && event.key === 'F4') {
    event.preventDefault()
    void nativeTransport.ipcRenderer.invoke('hydra-desktop:chrome-action', 'close-shortcut')
    return
  }
  if (!event.ctrlKey || event.metaKey) return
  const key = event.key.toLowerCase()
  const shortcut = event.shiftKey ? (!event.altKey && key === 'b' ? 'browser' : undefined)
    : event.altKey ? (key === 's' ? 'side-chat' : undefined)
      : key === 'p' ? 'files' : key === 't' ? 'browser' : event.code === 'Backquote' ? 'terminal' : undefined
  if (shortcut !== undefined) {
    event.preventDefault()
    event.stopImmediatePropagation()
    window.hydraDesktopReceive({ event: 'hydra-desktop:panel-shortcut', value: shortcut })
    return
  }
  if (event.altKey) return
  const action = key === '+' || key === '=' ? 'zoom-in' : !event.shiftKey && key === '-' ? 'zoom-out'
    : !event.shiftKey && key === '0' ? 'reset-zoom' : !event.shiftKey && key === 'w' ? 'close-shortcut' : undefined
  if (action !== undefined) {
    event.preventDefault()
    event.stopImmediatePropagation()
    void nativeTransport.ipcRenderer.invoke('hydra-desktop:chrome-action', action)
  }
}, true)
