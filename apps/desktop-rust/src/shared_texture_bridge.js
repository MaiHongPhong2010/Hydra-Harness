(origin => {
  if (window !== top || location.origin !== origin || location.pathname !== '/') return
  if (typeof window.chrome?.webview?.getTextureStream !== 'function'
    || typeof MediaStreamTrackProcessor !== 'function' || typeof VideoFrame !== 'function') return

  const invoke = request => window.__TAURI_INTERNALS__.invoke('shared_texture_event', { request })
  let listener
  let current
  let closing = Promise.resolve()

  function disconnect(connection, notify = true) {
    if (current !== connection) return
    current = undefined
    connection.held?.close()
    connection.held = undefined
    connection.reader?.cancel().catch(() => {})
    connection.track?.stop()
    if (notify) closing = invoke({ kind: 'disconnect', connectionId: connection.id }).catch(() => {})
  }

  function fail(connection, error) {
    if (current !== connection) return
    disconnect(connection)
    console.warn('Native shared texture stream stopped', error)
  }

  async function start(connection) {
    await closing
    if (current !== connection) return
    const connectionId = connection.id
    await invoke({ kind: 'subscribe', connectionId })
  }

  function connect() {
    if (!listener || current) return
    const connection = { id: crypto.randomUUID() }
    current = connection
    start(connection).catch(error => fail(connection, error))
  }

  async function openTrack(connection) {
    const media = await window.chrome.webview.getTextureStream(connection.id)
    const [track] = media.getVideoTracks()
    if (current !== connection) {
      track.stop()
      return
    }
    connection.track = track
    track.addEventListener('ended', () => {
      if (current !== connection) return
      disconnect(connection)
      connect()
    }, { once: true })
    connection.reader = new MediaStreamTrackProcessor({ track }).readable.getReader()
  }

  async function read(connection, { id, metadata }) {
    const owner = listener
    const connectionId = connection.id
    await connection.opening
    if (current !== connection) return
    const { value: frame, done } = await connection.reader.read()
    if (done) throw new Error('The native video track ended.')
    if (current !== connection) {
      frame.close()
      return
    }
    connection.held = frame
    await invoke({ kind: 'delivered', connectionId, id })
    if (current !== connection) return
    const release = () => {
      if (connection.held !== frame) return
      connection.held = undefined
      frame.close()
      connection.returning = id
      invoke({ kind: 'release', connectionId, id }).catch(error => fail(connection, error))
    }
    if (!owner || listener !== owner) return release()
    try {
      owner.callback(Object.freeze({ frame, metadata, release }))
    } catch (error) {
      release()
      console.warn('Shared texture listener failed', error)
    }
  }

  addEventListener('hydra:shared-texture', ({ detail }) => {
    const connection = current
    if (!connection || detail?.connectionId !== connection.id) return
    if (detail.kind === 'lost') {
      disconnect(connection, false)
      connect()
    }
    if (detail.kind === 'start' && !connection.opening) {
      connection.opening = openTrack(connection).catch(error => fail(connection, error))
    }
    if (detail.kind === 'settled' && connection.returning === detail.id) {
      connection.returning = undefined
      if (!listener) disconnect(connection)
    }
    if (detail.kind === 'frame') read(connection, detail).catch(error => fail(connection, error))
  })
  addEventListener('pagehide', () => { if (current) disconnect(current) })
  Object.defineProperty(window, 'hydraSharedTexture', {
    value: Object.freeze({
      onFrame(callback) {
        if (typeof callback !== 'function') throw new TypeError('A frame callback is required.')
        if (listener) throw new Error('Only one frame listener can own the stream.')
        const owner = { callback }
        listener = owner
        connect()
        return () => {
          if (listener !== owner) return
          listener = undefined
          if (current && !current.held && !current.returning) disconnect(current)
        }
      },
    }),
  })
})
