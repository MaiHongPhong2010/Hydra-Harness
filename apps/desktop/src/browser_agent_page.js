(command => {
  const maxElements = 160
  const visible = element => {
    if (element.hidden || element.getAttribute('aria-hidden') === 'true') return false
    const rect = element.getBoundingClientRect()
    return rect.width > 0 && rect.height > 0 && getComputedStyle(element).visibility === 'visible'
  }
  const label = element => String(element.getAttribute('aria-label') || element.labels?.[0]?.innerText
    || element.placeholder || element.innerText || element.title || '').trim().replace(/\s+/g, ' ').slice(0, 160)
  const elements = () => Array.from(document.querySelectorAll(
    'a[href],button,input:not([type=hidden]),textarea,select,[role=button],[contenteditable=true]'
  )).filter(visible).slice(0, maxElements)
  const stateKey = '__hydraBrowserElements'
  const indexBase = command.document * maxElements
  const observed = index => globalThis[stateKey]?.[index - indexBase]
  const fail = message => ({ success: false, message })
  const ok = message => ({ success: true, message })
  if (command.method === 'snapshot') {
    const found = elements()
    globalThis[stateKey] = found
    const content = found.map((element, index) =>
      `[${indexBase + index}]<${element.localName}> ${label(element)}`
    ).join('\n')
    return { content, text: (document.body?.innerText || '').slice(0, 5000), capturedAt: new Date().toISOString() }
  }
  if (command.method === 'scroll') {
    const element = command.index === undefined ? undefined : observed(command.index)
    if (command.index !== undefined && (!element?.isConnected || !visible(element))) {
      return fail('Observe the page again and select a visible element.')
    }
    const height = element?.clientHeight ?? innerHeight
    const distance = (command.down === false ? -1 : 1) * Math.min(8000,
      command.pixels ?? height * (command.numPages ?? 1))
    if (element) element.scrollBy(0, distance)
    else window.scrollBy(0, distance)
    return ok('Scrolled')
  }
  const target = args => {
    if (Number.isSafeInteger(args.index)) return observed(args.index)
    if (typeof args.target === 'string') {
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
    && !element.disabled && !element.readOnly
  if (command.method === 'click_element') {
    const element = target(command)
    if (!usable(element)) return fail('Observe the page again and select a visible element.')
    if (element instanceof HTMLInputElement && element.type === 'file') return fail('File selection is unavailable.')
    element.scrollIntoView({ block: 'center', inline: 'nearest' })
    if (!(element instanceof HTMLElement)) return fail('Choose an interactive page control.')
    element.click()
    return ok('Clicked element')
  }
  if (command.method === 'input_text' || command.method === 'fill_fields') {
    const fields = command.method === 'fill_fields' ? command.fields : [command]
    if (!Array.isArray(fields) || fields.length > 32) return fail('Too many fields.')
    const targets = fields.map(field => ({ field, element: target(field) }))
    for (const {field, element} of targets) {
      if (!usable(element) || typeof field.text !== 'string'
        || !(element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement)
        || ['file', 'password'].includes(element.type)) return fail('Choose a visible text field.')
    }
    for (const {field, element} of targets) {
      const prototype = element instanceof HTMLInputElement ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype
      Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, field.text)
      element.dispatchEvent(new Event('input', { bubbles: true }))
      element.dispatchEvent(new Event('change', { bubbles: true }))
    }
    return ok('Entered text')
  }
  return fail('This operation is unavailable in the desktop Browser.')
})
