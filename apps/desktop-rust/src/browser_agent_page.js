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
    'a[href],button,input:not([type=hidden]),textarea,select,[role=button],[contenteditable=true],[contenteditable=""],[contenteditable=plaintext-only],[draggable=true]'
  )).filter(element => visible(element) || fileInput(element)).slice(0, maxElements)
  const stateKey = '__hydraBrowserElements'
  const indexBase = command.document * maxElements
  const observed = index => globalThis[stateKey]?.[index - indexBase]
  const fail = message => ({ success: false, message })
  const ok = message => ({ success: true, message })
  if (command.method === 'find_element') return command.find(command)
  let frameField
  const scopedRef = typeof command.target === 'string' && /^e\d+s\d+r\d+$/.test(command.target)
  if (scopedRef || typeof command.target === 'string' && /^e\d+i\d+$/.test(command.target)) {
    if (!['input_text', 'fill_field', 'select_option'].includes(command.method)
      || command.index !== undefined || command.name !== undefined) {
      return fail('Iframe find refs support type, select-option and form fill.')
    }
    frameField = command.find?.({ ...command, method: scopedRef ? 'resolve_scoped_find' : 'resolve_frame_find' })
    if (!frameField) return fail('The iframe field changed. Find it again before acting.')
    command.frameForm = true
  }
  const feedback = (kind, element, point) => {
    if (frameField || typeof command.feedback !== 'function') return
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
    return { content, text: command.structuredSnapshot ? '' : (document.body?.innerText || '').slice(0, 5000), capturedAt: new Date().toISOString() }
  }
  const target = args => {
    if (frameField) return frameField.element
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
  const editable = element => usable(element) && element instanceof element.ownerDocument.defaultView.HTMLElement
    && element.isContentEditable && !element.matches('input, textarea, select') && element.getAttribute('aria-readonly') !== 'true'
  const editorFocused = element => {
    for (let node = element; node; node = node.ownerDocument.defaultView.frameElement) {
      if (node.ownerDocument.activeElement !== node) return false
    }
    return true
  }
  const editorState = command.editorState || globalThis
  if (command.method === 'validate_editable' || command.method === 'verify_editable') {
    const pending = editorState.__hydraBrowserEditable
    const verifying = command.method === 'verify_editable'
    if (verifying) delete editorState.__hydraBrowserEditable
    if (!pending || pending.document !== command.document || !editable(pending.element)
      || !editorFocused(pending.element) || pending.frame && !pending.frame.current(!verifying)) {
      return fail('The editor changed. Observe the page again.')
    }
    if (verifying) {
      const text = pending.text.replace(/\r\n/g, '\n')
      let actual = pending.element.innerText.replace(/\r\n/g, '\n')
      const last = pending.element.lastElementChild
      // Chromium retains an extra blank block so the caret can occupy the final empty line.
      if (text.endsWith('\n') && actual === text + '\n' && last?.localName === 'div'
        && last.childNodes.length === 1 && last.firstChild.localName === 'br') actual = actual.slice(0, -1)
      return actual === text
        ? ok('Entered text') : fail('The editor did not retain the requested text. Observe the page again.')
    }
    const editorDocument = pending.element.ownerDocument
    const selection = editorDocument.getSelection()
    const range = editorDocument.createRange()
    range.selectNodeContents(pending.element)
    if (!selection || selection.rangeCount !== 1
      || selection.getRangeAt(0).compareBoundaryPoints(Range.START_TO_START, range) !== 0
      || selection.getRangeAt(0).compareBoundaryPoints(Range.END_TO_END, range) !== 0) {
      return fail('The editor selection changed. Observe the page again.')
    }
    return ok('Editor ready')
  }
  const clickPoint = element => {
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
  const selectOption = (element, text) => {
    const realm = element?.ownerDocument.defaultView ?? window
    if (!usable(element) || !(element instanceof realm.HTMLSelectElement) || typeof text !== 'string') return fail('Choose a visible dropdown.')
    const options = Array.from(element.options).filter(option => option.label.trim() === text
      && !option.disabled && !option.parentElement?.disabled)
    if (options.length !== 1) return fail('Choose one enabled option by its unique visible label.')
    element.focus({ preventScroll: true })
    if (frameField && !frameField.current(true)) return fail('The iframe field changed. Find it again before acting.')
    if (command.frameCurrent && !command.frameCurrent()) return fail('The iframe document changed. Observe the page again.')
    if (!usable(element) || !options[0].isConnected || !element.contains(options[0])
      || options[0].label.trim() !== text || options[0].disabled || options[0].parentElement?.disabled) {
      return fail('The dropdown changed. Observe the page again.')
    }
    for (const option of element.options) option.selected = option === options[0]
    element.dispatchEvent(new realm.Event('input', { bubbles: true }))
    element.dispatchEvent(new realm.Event('change', { bubbles: true }))
    if (frameField && !frameField.current(false)
      || !usable(element) || !options[0].isConnected || !options[0].selected) return fail('The field changed before its selection was confirmed. Observe the page again.')
    feedback('select', element)
    return ok('Selected option')
  }
  if (command.method === 'verify_fill') {
    const pending = globalThis.__hydraBrowserFill
    delete globalThis.__hydraBrowserFill
    if (!pending || pending.document !== command.document || !usable(pending.element)
      || pending.element.type !== pending.type || pending.element.checked !== pending.checked) {
      return fail('The checked field changed or did not accept the requested state. Observe the page again.')
    }
    return ok('Set checked state')
  }
  if (command.method === 'scroll' || command.method === 'scroll_horizontally') {
    const horizontal = command.method === 'scroll_horizontally'
    const element = command.index === undefined ? undefined : observed(command.index)
    if (command.index !== undefined && !usable(element)) return fail('Observe the page again and select a visible element.')
    const direction = horizontal ? command.right : command.down
    if (typeof direction !== 'boolean') return fail('Choose a scroll direction.')
    const offset = horizontal ? 'scrollLeft' : 'scrollTop'
    const size = horizontal ? 'clientWidth' : 'clientHeight'
    const extent = horizontal ? 'scrollWidth' : 'scrollHeight'
    const overflow = horizontal ? 'overflowX' : 'overflowY'
    const root = document.scrollingElement || document.documentElement
    let pageOverflow = getComputedStyle(root)[overflow]
    if (pageOverflow === 'visible' && root === document.documentElement && document.body) pageOverflow = getComputedStyle(document.body)[overflow]
    const viewportSize = document.compatMode === 'CSS1Compat' ? root[size] : horizontal ? innerWidth : innerHeight
    const pageScrollable = root[extent] > viewportSize && !['hidden', 'clip'].includes(pageOverflow)
    const parent = node => node.assignedSlot ?? node.parentElement ?? node.getRootNode().host
    const scrollable = node => node instanceof HTMLElement && node[extent] > node[size]
      && ['auto', 'scroll', 'overlay'].includes(getComputedStyle(node)[overflow])
    const visiblePane = node => {
      for (let current = node; current; current = parent(current)) {
        const style = getComputedStyle(current)
        if (current.hidden || current.getAttribute('aria-hidden') === 'true'
          || style.visibility !== 'visible' || style.display === 'none' || style.opacity === '0') return false
      }
      const rect = node.getBoundingClientRect()
      return rect.right > 0 && rect.bottom > 0 && rect.left < innerWidth && rect.top < innerHeight
    }
    const ancestor = start => {
      let count = 0
      for (let node = start; node && node !== root && count++ < 128; node = parent(node)) {
        if (scrollable(node) && visiblePane(node)) return node
      }
    }
    let scroller
    if (element) {
      scroller = ancestor(element)
      if (!scroller && element.getRootNode({ composed: true }) === document && pageScrollable) scroller = root
    } else {
      if (pageScrollable) scroller = root
      if (!scroller) {
        let focused = document.activeElement
        while (focused?.shadowRoot?.activeElement) focused = focused.shadowRoot.activeElement
        scroller = ancestor(focused)
      }
      if (!scroller) {
        const minimum = (horizontal ? innerWidth : innerHeight) / 2
        const roots = [document]
        let scanned = 0
        for (let tree = 0; tree < roots.length && !scroller && scanned < 5000; tree++) {
          const nodes = document.createTreeWalker(roots[tree], NodeFilter.SHOW_ELEMENT)
          for (let node = nodes.nextNode(); node && scanned++ < 5000; node = nodes.nextNode()) {
            if (node.shadowRoot) roots.push(node.shadowRoot)
            if (node !== root && node !== document.body && node[size] >= minimum
              && scrollable(node) && visiblePane(node)) { scroller = node; break }
          }
        }
      }
    }
    const pixels = command.pixels ?? (scroller === root ? horizontal ? innerWidth : innerHeight
      : scroller?.[size] || (horizontal ? innerWidth : innerHeight)) * (command.numPages ?? 1)
    if (!Number.isFinite(pixels) || pixels <= 0 || pixels > 8000) return fail('Scroll distance must be greater than zero and at most 8000 pixels.')
    if (!scroller) return fail('No visible scrollable page or container was found on this axis.')
    const distance = (direction ? 1 : -1) * pixels
    const page = scroller === root
    const currentOffset = () => page ? horizontal ? scrollX : scrollY : scroller[offset]
    const before = currentOffset()
    ;(page ? window : scroller).scrollBy({ left: horizontal ? distance : 0, top: horizontal ? 0 : distance, behavior: 'instant' })
    const moved = currentOffset() - before
    if (!Number.isFinite(moved)) return fail('The scroll result could not be confirmed. Observe the page again.')
    const location = page ? 'page' : 'container'
    if (moved === 0) return fail(`Already at the ${horizontal ? direction ? 'right' : 'left' : direction ? 'bottom' : 'top'} edge of this ${location}.`)
    feedback(horizontal ? direction ? 'right' : 'left' : direction ? 'down' : 'up', scroller)
    return ok(`Scrolled ${location} by ${Math.round(moved * 100) / 100} CSS pixels ${horizontal ? 'horizontally' : 'vertically'}.`)
  }
  if (command.method === 'hover_element' || command.method === 'click_element') {
    if (command.method === 'click_element') delete globalThis.__hydraBrowserClick
    const element = target(command)
    if (!usable(element)) return fail('Observe the page again and select a visible element.')
    if (command.method === 'click_element' && (fileInput(element) || fileInput(element.closest('label')?.control))) {
      return fail('File selection is unavailable. Use the approved upload tool.')
    }
    const point = clickPoint(element)
    if (point.success && command.method === 'click_element') globalThis.__hydraBrowserClick = { element, x: point.x, y: point.y, document: command.document }
    return point
  }
  if (command.method === 'select_option') {
    return selectOption(target(command), command.text)
  }
  if (command.method === 'select_text') {
    const coordinates = [command.startX, command.startY, command.endX, command.endY]
    const selection = window.getSelection()
    if (!selection) return fail('Page text selection is unavailable.')
    const readable = element => element?.isConnected && visible(element)
      && !element.matches(':disabled') && element.getAttribute('aria-disabled') !== 'true'
    let selectedText
    if (coordinates.some(value => value !== undefined)) {
      if (!coordinates.every((value, index) => Number.isFinite(value) && value >= 0
        && value < (index % 2 ? innerHeight : innerWidth))) return fail('Choose text inside the page viewport.')
      const start = document.caretRangeFromPoint(command.startX, command.startY)
      const end = document.caretRangeFromPoint(command.endX, command.endY)
      if (!start || !end || !start.startContainer.isConnected || !end.startContainer.isConnected) return fail('Choose text inside the page viewport.')
      selection.setBaseAndExtent(start.startContainer, start.startOffset, end.startContainer, end.startOffset)
      if (selection.anchorNode !== start.startContainer || selection.anchorOffset !== start.startOffset
        || selection.focusNode !== end.startContainer || selection.focusOffset !== end.startOffset) {
        return fail('The text selection changed. Observe the page again.')
      }
      selectedText = selection.toString()
    } else {
      const element = target(command)
      if (!readable(element) || fileInput(element) || element.type === 'password') return fail('Choose visible page text.')
      if (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement) {
        const readableInput = () => readable(element) && !fileInput(element) && element.type !== 'password'
          && element.selectionStart !== null && element.selectionEnd !== null
        if (!readableInput()) return fail('Choose visible page text.')
        const value = element.value
        element.focus({ preventScroll: true })
        if (!readableInput() || document.activeElement !== element || element.value !== value) {
          return fail('The text selection target changed. Observe the page again.')
        }
        element.select()
        if (!readableInput() || document.activeElement !== element || element.value !== value
          || element.selectionStart !== 0 || element.selectionEnd !== value.length) {
          return fail('The text selection could not be confirmed. Observe the page again.')
        }
        selectedText = element.value.slice(element.selectionStart, element.selectionEnd)
      } else {
        const range = document.createRange()
        range.selectNodeContents(element)
        selection.removeAllRanges()
        selection.addRange(range)
        if (!readable(element) || selection.rangeCount !== 1
          || selection.getRangeAt(0).compareBoundaryPoints(Range.START_TO_START, range) !== 0
          || selection.getRangeAt(0).compareBoundaryPoints(Range.END_TO_END, range) !== 0) {
          return fail('The text selection could not be confirmed. Observe the page again.')
        }
        selectedText = selection.toString()
      }
    }
    feedback('select', coordinates.every(Number.isFinite) ? undefined : target(command),
      coordinates.every(Number.isFinite) ? [command.endX, command.endY] : undefined)
    return { success: selectedText.length > 0, message: `Selected text: "${selectedText}".`, selectedText }
  }
  if (command.method === 'drop_element') {
    const element = observed(command.index)
    return usable(element) && !element.matches('iframe,frame,object,embed') ? element : null
  }
  if (command.method === 'upload_input') {
    const element = observed(command.index)
    return element?.isConnected && fileInput(element) && !element.matches(':disabled') ? element : null
  }
  if (command.method === 'input_text' || command.method === 'fill_field') {
    delete editorState.__hydraBrowserEditable
    const element = target(command)
    if (!usable(element) || typeof command.text !== 'string') return fail('Choose a visible form field.')
    const realm = element.ownerDocument.defaultView
    const textInput = element instanceof realm.HTMLInputElement
    const editing = editable(element)
    if (command.frameForm === true && !(editing || element instanceof realm.HTMLTextAreaElement
      || textInput && ['text', 'search', 'email', 'url', 'tel'].includes(element.type)
      || command.method === 'fill_field' && element instanceof realm.HTMLSelectElement)) {
      return fail('Iframe forms support text fields, editors, textareas and native dropdowns.')
    }
    if (command.method === 'fill_field') {
      delete globalThis.__hydraBrowserFill
      if (element instanceof realm.HTMLSelectElement) return selectOption(element, command.text)
      if (element instanceof HTMLInputElement && ['checkbox', 'radio'].includes(element.type)) {
        if (!['true', 'false'].includes(command.text)) return fail('Checkbox and radio values must be true or false.')
        const checked = command.text === 'true'
        if (element.type === 'radio' && !checked) return fail('Select another radio option to clear this one.')
        if (element.checked === checked) return ok('Checked state already set')
        const point = clickPoint(element)
        if (!point.success) return point
        globalThis.__hydraBrowserFill = { element, document: command.document, type: element.type, checked, before: element.checked }
        globalThis.__hydraBrowserClick = { element, document: command.document, x: point.x, y: point.y }
        return { ...point, fillChecked: checked }
      }
    }
    if (editing) {
      element.focus({ preventScroll: true })
      if (!editable(element) || !editorFocused(element) || frameField && !frameField.current(true)
        || command.frameCurrent && !command.frameCurrent()) {
        return fail('The editor changed. Observe the page again.')
      }
      const selection = element.ownerDocument.getSelection()
      if (!selection) return fail('The editor selection is unavailable.')
      selection.selectAllChildren(element)
      editorState.__hydraBrowserEditable = { element, frame: frameField, document: command.document, text: command.text }
      return { success: true, editableText: command.text }
    }
    const textField = () => usable(element) && (element instanceof realm.HTMLTextAreaElement
      || command.frameForm === true && textInput && ['text', 'search', 'email', 'url', 'tel'].includes(element.type)
      || command.frameForm !== true && textInput
        && !['file', 'password', 'checkbox', 'radio', 'button', 'submit', 'reset', 'image', 'range', 'color', 'hidden'].includes(element.type))
    if (!textField()) return fail('Choose a visible text field.')
    element.focus({ preventScroll: true })
    if (frameField && !frameField.current(true)) return fail('The iframe field changed. Find it again before acting.')
    if (command.frameCurrent && !command.frameCurrent()) return fail('The iframe document changed. Observe the page again.')
    if (!textField()) return fail('The field changed. Observe the page again.')
    const prototype = textInput ? realm.HTMLInputElement.prototype : realm.HTMLTextAreaElement.prototype
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(element, command.text)
    element.dispatchEvent(new realm.Event('input', { bubbles: true }))
    element.dispatchEvent(new realm.Event('change', { bubbles: true }))
    if (frameField && !frameField.current(false)
      || !textField() || element.value !== command.text) return fail('The field changed before its value was confirmed. Observe the page again.')
    feedback('type', element)
    return ok('Entered text')
  }
  return fail('This operation is unavailable in the desktop Browser.')
})
