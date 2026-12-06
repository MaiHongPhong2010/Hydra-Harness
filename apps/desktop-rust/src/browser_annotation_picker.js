function pickAnnotation(ticket, point) {
  const clean = (text, limit) => String(text ?? '').replace(/\s+/gu, ' ').trim().slice(0, limit)
  const clip = (left, top, right, bottom) => {
    const x = Math.max(0, Math.floor(left))
    const y = Math.max(0, Math.floor(top))
    const width = Math.min(10000, Math.min(innerWidth, Math.ceil(right)) - x)
    const height = Math.min(10000, Math.min(innerHeight, Math.ceil(bottom)) - y)
    return width > 0 && height > 0 ? { x, y, width, height } : null
  }
  const hasRectangularAxes = frame => {
    const view = frame.ownerDocument.defaultView
    for (let node = frame; node; node = node.parentElement) {
      const { transform, rotate, scale, perspective } = view.getComputedStyle(node)
      if (rotate !== 'none' || scale !== 'none' || perspective !== 'none') return false
      if (transform === 'none') continue
      const matrix = new DOMMatrixReadOnly(transform)
      if (!matrix.is2D || matrix.b !== 0 || matrix.c !== 0 || matrix.a <= 0 || matrix.d <= 0) return false
    }
    return true
  }
  const shadowHit = (element, x, y) => {
    while (element.shadowRoot) {
      const root = element.shadowRoot
      const inner = root.elementsFromPoint(x, y).find(candidate => candidate.getRootNode() === root)
      if (!inner) break
      element = inner
    }
    return element
  }
  const frameHit = (target, x, y, depth) => {
    const element = shadowHit(target, x, y)
    const bounds = element.getBoundingClientRect()
    const frame = { element, bounds }
    if (depth === 8 || element.localName !== 'iframe') return frame
    const document = element.contentDocument
    const view = document?.defaultView
    if (!view || !element.offsetWidth || !element.offsetHeight || !hasRectangularAxes(element)) return frame

    const style = element.ownerDocument.defaultView.getComputedStyle(element)
    const scaleX = bounds.width / element.offsetWidth
    const scaleY = bounds.height / element.offsetHeight
    const left = bounds.left + (element.clientLeft + parseFloat(style.paddingLeft)) * scaleX
    const top = bounds.top + (element.clientTop + parseFloat(style.paddingTop)) * scaleY
    const localX = (x - left) / scaleX
    const localY = (y - top) / scaleY
    if (!(localX >= 0 && localX < view.innerWidth && localY >= 0 && localY < view.innerHeight)) return frame

    const child = document.elementFromPoint(localX, localY)
    if (!child) return frame
    const hit = frameHit(child, localX, localY, depth + 1)
    return {
      element: hit.element,
      bounds: {
        left: left + Math.max(0, hit.bounds.left) * scaleX,
        top: top + Math.max(0, hit.bounds.top) * scaleY,
        right: left + Math.min(view.innerWidth, hit.bounds.right) * scaleX,
        bottom: top + Math.min(view.innerHeight, hit.bounds.bottom) * scaleY,
      },
    }
  }
  const boundsAt = (x, y, overlay) => {
    const target = overlay
      ? document.elementsFromPoint(x, y).find(element => element !== overlay)
      : document.elementFromPoint(x, y)
    if (!target) return null
    const { element, bounds: { left, top, right, bottom } } = frameHit(target, x, y, 0)
    const rect = clip(left, top, right, bottom)
    return rect && { element, rect }
  }
  const preview = element => {
    if (element.matches('input, textarea, script, style') || element.isContentEditable) return ''
    const text = element.ownerDocument.createTreeWalker(element, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
      acceptNode: node => node.nodeType === Node.ELEMENT_NODE && node.matches('input, textarea, script, style, [contenteditable], [hidden]')
        ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
    })
    let value = ''
    for (let count = 0, node; count < 256 && value.length < 900 && (node = text.nextNode()); count++) {
      if (node.nodeType === Node.TEXT_NODE) value += node.data.slice(0, 900 - value.length)
    }
    return value
  }
  const at = (x, y, overlay) => {
    const hit = boundsAt(x, y, overlay)
    if (!hit) return null
    const { element, rect } = hit
    const text = preview(element)
    const value = { kind: 'browser-element', rect, preview: clean('<' + element.localName + '>' + text, 1024) }
    if (element.getRootNode() !== document) {
      Object.defineProperty(value, 'current', { value: () => {
        const hit = boundsAt(x, y)
        return hit?.element === element && Object.keys(rect).every(key => rect[key] === hit.rect[key])
      } })
    }
    return value
  }
  const withTitle = value => {
    if (!value) return null
    const viewport = window.visualViewport
    return Object.assign(value, {
      title: clean(document.title, 160),
      viewport: viewport ? { x: viewport.pageLeft, y: viewport.pageTop, width: viewport.width, height: viewport.height } : null,
    })
  }
  if (point) return withTitle(at(point[0], point[1]))

  return new Promise(resolve => {
    globalThis.hydraCancelAnnotation?.()
    const previousFocus = document.activeElement
    const overlay = document.createElement('div')
    const shadow = overlay.attachShadow({ mode: 'closed' })
    const outline = document.createElement('div')
    const tip = document.createElement('div')
    // Pointer events inside an iframe do not reach the top document's listeners.
    overlay.style.cssText = 'all:initial!important;position:fixed!important;inset:0!important;z-index:2147483647!important;pointer-events:auto!important'
    overlay.tabIndex = -1
    outline.style.cssText = 'position:absolute;display:none;pointer-events:none;border:2px solid #407aff;background:#407aff24;box-sizing:border-box'
    tip.style.cssText = 'position:absolute;pointer-events:none;left:12px;top:12px;color:#fff;background:#17213a;padding:8px 12px;border-radius:6px;font:13px system-ui'
    tip.textContent = 'Click an element or drag to select a region. Press Esc to cancel.'
    shadow.append(outline, tip)
    document.documentElement.append(overlay)
    overlay.focus({ preventScroll: true })
    const events = new AbortController()
    let start
    let finished = false
    const finish = value => {
      if (finished) return
      finished = true
      clearTimeout(timeout)
      events.abort()
      const restoreFocus = document.activeElement === overlay
      overlay.remove()
      if (restoreFocus && previousFocus?.isConnected) previousFocus.focus({ preventScroll: true })
      if (globalThis.hydraCancelAnnotation === cancel) delete globalThis.hydraCancelAnnotation
      resolve(withTitle(value))
    }
    const cancel = id => { if (id === undefined || id === ticket) finish(null) }
    globalThis.hydraCancelAnnotation = cancel
    const timeout = setTimeout(cancel, 45000)
    const listen = (name, handler) => window.addEventListener(name, event => {
      if (event.isTrusted) handler(event)
    }, { capture: true, signal: events.signal })
    const consume = event => { event.preventDefault(); event.stopImmediatePropagation() }
    const region = ({ clientX: x, clientY: y }) => clip(Math.min(start.x, x), Math.min(start.y, y), Math.max(start.x, x), Math.max(start.y, y))
    listen('keydown', event => {
      if (event.key === 'Escape') { consume(event); cancel() }
    })
    listen('pointerdown', event => {
      if (!event.isPrimary || event.button !== 0) return
      consume(event)
      start = { x: event.clientX, y: event.clientY }
    })
    listen('pointermove', event => {
      if (!event.isPrimary) return
      const rect = start ? region(event) : boundsAt(event.clientX, event.clientY, overlay)?.rect
      outline.style.display = rect ? 'block' : 'none'
      if (rect) Object.assign(outline.style, { left: `${rect.x}px`, top: `${rect.y}px`, width: `${rect.width}px`, height: `${rect.height}px` })
    })
    listen('pointercancel', cancel.bind(null, ticket))
    listen('contextmenu', consume)
    listen('click', consume)
    listen('pointerup', event => {
      if (!start || !event.isPrimary || event.button !== 0) return
      consume(event)
      const dragging = Math.hypot(event.clientX - start.x, event.clientY - start.y) >= 4
      const rect = dragging && region(event)
      const result = dragging ? (rect && { kind: 'browser-region', rect, preview: 'Selected region' }) : at(event.clientX, event.clientY, overlay)
      // Keep the click listener through the compatibility click dispatched after pointerup.
      setTimeout(() => finish(result || null), 0)
    })
  })
}
