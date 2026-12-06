function pickAnnotation(ticket, point) {
  const clean = (text, limit) => String(text ?? '').replace(/\s+/gu, ' ').trim().slice(0, limit)
  const clip = (left, top, right, bottom) => {
    const x = Math.max(0, Math.floor(left))
    const y = Math.max(0, Math.floor(top))
    const width = Math.min(10000, Math.min(innerWidth, Math.ceil(right)) - x)
    const height = Math.min(10000, Math.min(innerHeight, Math.ceil(bottom)) - y)
    return width > 0 && height > 0 ? { x, y, width, height } : null
  }
  const boundsAt = (x, y, overlay) => {
    const element = overlay
      ? document.elementsFromPoint(x, y).find(element => element !== overlay)
      : document.elementFromPoint(x, y)
    if (!element) return null
    const { left, top, right, bottom } = element.getBoundingClientRect()
    const rect = clip(left, top, right, bottom)
    return rect && { element, rect }
  }
  const preview = element => {
    if (element.matches('input, textarea, script, style') || element.isContentEditable) return ''
    const text = document.createTreeWalker(element, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, {
      acceptNode: node => node.nodeType === Node.ELEMENT_NODE && node.matches('input, textarea, script, style, [contenteditable], [hidden]')
        ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT,
    })
    let value = ''
    for (let count = 0, node; count < 256 && value.length < 900 && (node = text.nextNode()); count++) {
      if (node.nodeType === Node.TEXT_NODE) value += node.data.slice(0, 900 - value.length)
    }
    return value
  }
  const at = (x, y, overlay, embedded = false) => {
    const hit = boundsAt(x, y, overlay)
    if (!hit) return null
    const { element, rect } = hit
    const isFrame = element.matches('iframe, frame')
    if (embedded && !isFrame) return null
    const text = isFrame ? element.getAttribute('title') : preview(element)
    return { kind: 'browser-element', rect, preview: clean(`<${element.localName}>${text ?? ''}`, 1024) }
  }
  const withTitle = value => value && { ...value, title: clean(document.title, 160) }
  if (point) return withTitle(at(point.x, point.y, undefined, point.embedded))

  return new Promise(resolve => {
    globalThis.hydraCancelAnnotation?.()
    const overlay = document.createElement('div')
    const shadow = overlay.attachShadow({ mode: 'closed' })
    const outline = document.createElement('div')
    const tip = document.createElement('div')
    // A hit-testable layer keeps pointer events in this document over iframe content.
    overlay.style.cssText = 'all:initial!important;position:fixed!important;inset:0!important;z-index:2147483647!important;pointer-events:auto!important;cursor:crosshair!important'
    overlay.tabIndex = -1
    outline.style.cssText = 'position:absolute;display:none;border:2px solid #407aff;background:#407aff24;box-sizing:border-box'
    tip.style.cssText = 'position:absolute;left:12px;top:12px;color:#fff;background:#17213a;padding:8px 12px;border-radius:6px;font:13px system-ui'
    tip.textContent = 'Click an element or drag to select a region. Press Esc to cancel.'
    tip.setAttribute('role', 'status')
    shadow.append(outline, tip)
    const previousFocus = document.activeElement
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
      const restoreFocus = document.activeElement === overlay && document.hasFocus()
      overlay.remove()
      if (restoreFocus && previousFocus?.isConnected) previousFocus.focus?.({ preventScroll: true })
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
