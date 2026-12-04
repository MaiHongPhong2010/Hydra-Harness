(command => {
  const maxElements = 160
  const visible = element => {
    if (element.hidden || element.getAttribute('aria-hidden') === 'true') return false
    const rect = element.getBoundingClientRect()
    return rect.width > 0 && rect.height > 0 && getComputedStyle(element).visibility === 'visible'
  }
  const label = element => String(element.getAttribute('aria-label') || element.labels?.[0]?.innerText
    || element.placeholder || element.innerText || element.title || '').trim().replace(/\s+/g, ' ').slice(0, 160)
  const fileInput = element => element instanceof HTMLInputElement && element.type === 'file'
  const elements = () => Array.from(document.querySelectorAll(
    'a[href],button,input:not([type=hidden]),textarea,select,[role=button],[contenteditable=true],[draggable=true]'
  )).filter(element => visible(element) || fileInput(element)).slice(0, maxElements)
  const stateKey = '__hydraBrowserElements'
  const indexBase = command.document * maxElements
  const observed = index => globalThis[stateKey]?.[index - indexBase]
  const fail = message => ({ success: false, message })
  const ok = message => ({ success: true, message })
  if (command.method === 'find_element') return command.find(command)
  const feedback = (kind, element, point) => {
    if (typeof command.feedback !== 'function') return
    const rect = element?.getBoundingClientRect()
    const x = point?.[0] ?? (rect ? (Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2 : undefined)
    const y = point?.[1] ?? (rect ? (Math.max(0, rect.top) + Math.min(innerHeight, rect.bottom)) / 2 : undefined)
    try { command.feedback({ kind, ...(x === undefined ? {} : { x, y }) }) }
    catch { /* A site can replace or reject decoration nodes after a successful action. */ }
  }
  if (command.method === 'snapshot') {
    const found = elements()
    globalThis[stateKey] = found
    const content = found.map((element, index) =>
      `[${indexBase + index}]<${element.localName}> ${label(element)}`
    ).join('\n')
    return { content, text: (document.body?.innerText || '').slice(0, 5000), capturedAt: new Date().toISOString() }
  }
  const target = args => {
    if (Number.isSafeInteger(args.index)) return observed(args.index)
    if (typeof args.target === 'string') {
      if (/^e\d+f\d+$/.test(args.target)) return command.find({ method: 'resolve_find', document: command.document, target: args.target })
      if (/^e\d+$/.test(args.target)) return observed(Number(args.target.slice(1)))
      try {
        const matches = document.querySelectorAll(args.target)
        return matches.length === 1 ? matches[0] : undefined
      } catch { return undefined }
    }
    if (typeof args.name === 'string') {
      const matches = elements().filter(element => label(element) === args.name)
      return matches.length === 1 ? matches[0] : undefined
    }
  }
  const usable = element => element?.isConnected && visible(element)
    && !element.matches(':disabled') && !element.readOnly && element.getAttribute('aria-disabled') !== 'true'
  if (command.method === 'scroll' || command.method === 'scroll_horizontally') {
    const horizontal = command.method === 'scroll_horizontally'
    const element = command.index === undefined ? undefined : observed(command.index)
    if (command.index !== undefined && !usable(element)) return fail('Observe the page again and select a visible element.')
    const pixels = command.pixels ?? (element?.clientHeight || innerHeight) * (command.numPages ?? 1)
    if (!Number.isFinite(pixels) || pixels <= 0 || pixels > 8000) return fail('Scroll distance must be greater than zero and at most 8000 pixels.')
    const direction = horizontal ? command.right : command.down
    if (typeof direction !== 'boolean') return fail('Choose a scroll direction.')
    const distance = (direction ? 1 : -1) * pixels
    ;(element || window).scrollBy(horizontal ? distance : 0, horizontal ? 0 : distance)
    feedback(horizontal ? direction ? 'right' : 'left' : direction ? 'down' : 'up', element)
    return ok('Scrolled')
  }
  if (command.method === 'hover_element') {
    const element = target(command)
    if (!usable(element)) return fail('Observe the page again and select a visible element.')
    element.scrollIntoView({ block: 'center', inline: 'nearest' })
    const rect = element.getBoundingClientRect()
    const x = (Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2
    const y = (Math.max(0, rect.top) + Math.min(innerHeight, rect.bottom)) / 2
    const hit = document.elementFromPoint(x, y)
    if (!(x >= 0 && y >= 0 && x < innerWidth && y < innerHeight) || !hit || !(hit === element || element.contains(hit))) {
      return fail('The element is covered. Observe the page again.')
    }
    return { success: true, x, y }
  }
  if (command.method === 'select_option') {
    const element = target(command)
    if (!usable(element) || !(element instanceof HTMLSelectElement) || typeof command.text !== 'string') return fail('Choose a visible dropdown.')
    const options = Array.from(element.options).filter(option => option.label.trim() === command.text
      && !option.disabled && !option.parentElement?.disabled)
    if (options.length !== 1) return fail('Choose one enabled option by its unique visible label.')
    element.focus({ preventScroll: true })
    for (const option of element.options) option.selected = option === options[0]
    element.dispatchEvent(new Event('input', { bubbles: true }))
    element.dispatchEvent(new Event('change', { bubbles: true }))
    feedback('select', element)
    return ok('Selected option')
  }
  if (command.method === 'select_text') {
    const coordinates = [command.startX, command.startY, command.endX, command.endY]
    const selection = window.getSelection()
    if (!selection) return fail('Page text selection is unavailable.')
    if (coordinates.some(value => value !== undefined)) {
      if (!coordinates.every((value, index) => Number.isFinite(value) && value >= 0
        && value < (index % 2 ? innerHeight : innerWidth))) return fail('Choose text inside the page viewport.')
      const start = document.caretRangeFromPoint(command.startX, command.startY)
      const end = document.caretRangeFromPoint(command.endX, command.endY)
      if (!start || !end) return fail('Choose text inside the page viewport.')
      selection.setBaseAndExtent(start.startContainer, start.startOffset, end.startContainer, end.startOffset)
    } else {
      const element = target(command)
      if (!usable(element) || fileInput(element) || element.type === 'password') return fail('Choose visible page text.')
      if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
        if (element instanceof HTMLInputElement && !['text', 'search', 'url', 'tel', 'email'].includes(element.type)) return fail('Choose visible page text.')
        element.focus({ preventScroll: true })
        element.select()
      } else {
        const range = document.createRange()
        range.selectNodeContents(element)
        selection.removeAllRanges()
        selection.addRange(range)
      }
    }
    feedback('select', coordinates.every(Number.isFinite) ? undefined : target(command),
      coordinates.every(Number.isFinite) ? [command.endX, command.endY] : undefined)
    return ok('Selected text')
  }
  if (command.method === 'upload_input') {
    const element = observed(command.index)
    return element?.isConnected && fileInput(element) && !element.matches(':disabled') ? element : null
  }
  if (command.method === 'click_element') {
    const element = target(command)
    if (!usable(element)) return fail('Observe the page again and select a visible element.')
    if (element instanceof HTMLInputElement && element.type === 'file') return fail('File selection is unavailable.')
    element.scrollIntoView({ block: 'center', inline: 'nearest' })
    if (!(element instanceof HTMLElement)) return fail('Choose an interactive page control.')
    const rect = element.getBoundingClientRect()
    const point = [(Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2,
      (Math.max(0, rect.top) + Math.min(innerHeight, rect.bottom)) / 2]
    element.click()
    feedback('click', undefined, point)
    return ok('Clicked element')
  }
  if (command.method === 'input_text' || command.method === 'fill_fields') {
    const fields = command.method === 'fill_fields' ? command.fields : [command]
    if (!Array.isArray(fields) || fields.length > 32) return fail('Too many fields.')
    const targets = fields.map(field => ({ field, element: target(field) }))
    for (const {field, element} of targets) {
      element.focus({ preventScroll: true })
      if (!usable(element) || typeof field.text !== 'string'
        || !(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)
        || ['file', 'password'].includes(element.type)) return fail('Choose a visible text field.')
    }
    for (const {field, element} of targets) {
      const prototype = element instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype
      Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, field.text)
      element.dispatchEvent(new Event('input', { bubbles: true }))
      element.dispatchEvent(new Event('change', { bubbles: true }))
      feedback('type', element)
    }
    return ok('Entered text')
  }
  return fail('This operation is unavailable in the desktop Browser.')
})
