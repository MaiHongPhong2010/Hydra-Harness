(key => {
  if (window !== window.top) return
  const faults = { script: false, rejection: false, resource: false, csp: false }
  const contexts = new Map()
  const failedContexts = new Set()
  const getContext = HTMLCanvasElement.prototype.getContext
  const reflectApply = Reflect.apply
  const nativeError = console.error
  const raf = window.requestAnimationFrame.bind(window)
  const styleOf = window.getComputedStyle.bind(window)
  let frames = 0
  const frame = () => { frames++; raf(frame) }
  raf(frame)
  window.addEventListener('error', event => {
    if (event.target === window) faults.script = true
    else faults.resource = true
  }, true)
  window.addEventListener('unhandledrejection', () => { faults.rejection = true })
  window.addEventListener('securitypolicyviolation', () => { faults.csp = true })
  console.error = function (...args) {
    faults.script = true
    return reflectApply(nativeError, this, args)
  }
  HTMLCanvasElement.prototype.getContext = function (...args) {
    const context = reflectApply(getContext, this, args)
    const type = args[0]
    if (type !== '2d' && type !== 'webgl' && type !== 'webgl2' && type !== 'experimental-webgl') return context
    if (!context) { if (!contexts.has(this)) failedContexts.add(this); return context }
    failedContexts.delete(this)
    if (contexts.has(this)) return context
    const record = { drawn: false }
    contexts.set(this, record)
    const methods = type === '2d'
      ? ['drawImage', 'fill', 'fillRect', 'fillText', 'putImageData', 'stroke', 'strokeRect', 'strokeText']
      : ['drawArrays', 'drawElements', 'drawArraysInstanced', 'drawElementsInstanced']
    for (const method of methods) {
      const original = context[method]
      if (typeof original !== 'function') continue
      context[method] = function (...values) {
        const result = reflectApply(original, this, values)
        const count = method === 'drawArrays' || method === 'drawArraysInstanced' ? values[2]
          : method === 'drawElements' || method === 'drawElementsInstanced' ? values[1] : null
        if (count === null || count > 0) record.drawn = true
        return result
      }
    }
    return context
  }
  const visible = element => {
    const rect = element.getBoundingClientRect()
    if (rect.width <= 0 || rect.height <= 0) return false
    for (let current = element; current; current = current.parentElement) {
      const style = styleOf(current)
      if (style.display === 'none' || style.visibility === 'hidden' || style.opacity === '0') return false
    }
    return true
  }
  Object.defineProperty(window, key, {
    configurable: false,
    enumerable: false,
    writable: false,
    value: () => {
      const canvases = Array.from(document.querySelectorAll('canvas')).filter(visible)
      const canvas = canvases.length > 0 && canvases.some(element => !contexts.get(element)?.drawn)
      const body = document.body
      const content = !!body && (!!body.innerText.trim() || Array.from(body.querySelectorAll('canvas,img,svg,video,audio,input,button,iframe')).some(visible))
      const context = canvases.some(element => failedContexts.has(element))
      return { ...faults, ready: document.readyState === 'complete' && frames >= 2, context, canvas, content }
    },
  })
})
