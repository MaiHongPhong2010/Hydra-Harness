(() => {
  let finished = false
  let received = 0
  const pixels = []
  let timeout
  const report = (ok, detail) => {
    if (finished) return
    finished = true
    clearTimeout(timeout)
    void window.__TAURI_INTERNALS__.invoke('shared_texture_event', {
      request: { kind: 'smoke', ok, detail },
    })
  }
  const fail = error => report(false, error instanceof Error ? error.message : String(error))
  try {
    const bridge = window.hydraSharedTexture
    if (!bridge) throw new Error('The native shared texture bridge is unavailable.')
    timeout = setTimeout(() => report(false, `Received ${received} of 2 shared frames.`), 20000)
    bridge.onFrame((lease) => {
      const { release } = lease
      try {
        if (finished) return
        const frame = lease.frame
        const ordinal = received + 1
        if (!(frame instanceof VideoFrame)) throw new Error('The lease contains no native VideoFrame.')
        if (frame.format !== 'NV12' || frame.codedWidth !== 16 || frame.codedHeight !== 16
          || frame.displayWidth !== 16 || frame.displayHeight !== 16) {
          throw new Error(`Unexpected frame ${frame.format} ${frame.codedWidth}x${frame.codedHeight}.`)
        }
        if (lease.metadata?.ordinal !== ordinal) throw new Error(`Unexpected frame ordinal ${lease.metadata?.ordinal}.`)
        const canvas = document.createElement('canvas')
        canvas.width = canvas.height = 16
        const context = canvas.getContext('2d', { willReadFrequently: true })
        if (!context) throw new Error('Canvas pixel reads are unavailable.')
        context.drawImage(frame, 0, 0)
        const rgba = [...context.getImageData(8, 8, 1, 1).data]
        const dominant = ordinal === 1 ? 0 : 2
        if (rgba[dominant] <= 200 || rgba[3] !== 255
          || rgba.some((value, index) => index < 3 && index !== dominant && value >= 50)) {
          throw new Error(`Frame ${ordinal} has unexpected center pixel [${rgba.join(',')}].`)
        }
        pixels.push(rgba)
        received++
      } catch (error) {
        fail(error)
      } finally {
        release()
        release()
      }
      if (!finished && received === 2) {
        report(true, `NV12 16x16 red [${pixels[0].join(',')}], blue [${pixels[1].join(',')}].`)
      }
    })
    let exclusive = false
    try {
      bridge.onFrame(lease => lease.release())
    } catch {
      exclusive = true
    }
    if (!exclusive) throw new Error('A second frame listener was accepted.')
  } catch (error) {
    fail(error)
  }
})()
