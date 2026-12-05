(command => {
  const key = '__hydraBrowserFind'
  let state = globalThis[key]
  const clear = () => {
    state.refs.clear()
    for (const frame of state.frames.values()) frame.observer.disconnect()
    state.frames.clear()
  }
  const changed = records => {
    const feedback = globalThis.__hydraAgentFeedback?.host
    if (feedback) state.feedback.add(feedback)
    const owned = node => {
      for (let current = node; current; current = current.parentNode) {
        if (state.feedback.has(current)) return true
      }
      return false
    }
    return records.some(record => !owned(record.target) && !(record.type === 'childList'
      && [...record.addedNodes, ...record.removedNodes].every(owned)))
  }
  if (!state || state.document !== command.document) {
    state?.observer.disconnect()
    if (state) clear()
    const next = state?.next || 0
    state = { document: command.document, url: location.href, next, refs: new Map(), frames: new Map(), feedback: new WeakSet() }
    const feedback = globalThis.__hydraAgentFeedback?.host
    if (feedback) state.feedback.add(feedback)
    state.observer = new MutationObserver(records => { if (changed(records)) clear() })
    state.observer.observe(document, { subtree: true, childList: true, characterData: true, attributes: true })
    globalThis[key] = state
  }
  if (state.url !== location.href || changed(state.observer.takeRecords())) {
    clear()
    state.url = location.href
  }
  const exposed = element => {
    const style = element.ownerDocument.defaultView.getComputedStyle(element)
    return !element.hidden && !element.inert && element.getAttribute('aria-hidden') !== 'true'
      && style.display !== 'none' && style.visibility === 'visible' && style.opacity !== '0'
  }
  const visible = element => {
    for (let ancestor = element; ancestor; ancestor = ancestor.parentElement) {
      if (!exposed(ancestor)) return false
    }
    const rect = element.getBoundingClientRect()
    return rect.width > 0 && rect.height > 0
  }
  if (command.method === 'resolve_find') {
    const element = state.refs.get(command.target)
    return element?.isConnected ? element : undefined
  }
  if (command.method === 'resolve_frame_find') {
    const field = state.refs.get(command.target)
    if (!field?.frame || typeof command.frameOwner !== 'function') return undefined
    const { frame, element, control } = field
    const { owner, child, url } = frame.scope
    const current = beforeWrite => {
      if (control !== command.controlRevision || location.href !== state.url || !element.isConnected
        || element.ownerDocument !== child || command.frameOwner.call(frame.scope, owner, url) !== true) return false
      if (!beforeWrite) return true
      if (changed(state.observer.takeRecords())) clear()
      if (frame.observer.takeRecords().length) {
        frame.changed = true
        frame.observer.disconnect()
      }
      return state.refs.get(command.target) === field && !frame.changed && visible(element)
    }
    return current(true) ? { element, current } : undefined
  }
  const fail = message => ({ success: false, message })
  const selectors = [command.text, command.query, command.regex].filter(value => value !== undefined)
  if (selectors.length !== 1 || typeof selectors[0] !== 'string' || !selectors[0].trim() || selectors[0].length > 256) {
    return fail('Provide one text, query or regex containing 1 to 256 characters.')
  }
  let pattern
  if (command.regex !== undefined) {
    const literal = /^\/(.*)\/([imsu]*)$/su.exec(command.regex)
    try { pattern = new RegExp(literal?.[1] ?? command.regex, literal?.[2]) } catch {
      return fail('The search regex is invalid.')
    }
  }
  const needle = (command.text ?? command.query)?.toLowerCase()
  clear()
  const matches = []
  let scanned = 0
  let characters = 0
  let truncated = false
  let iframeMatch = false
  const frames = []
  const frameField = element => element.localName === 'textarea' || element.localName === 'select'
    || element.localName === 'input' && ['text', 'search', 'email', 'url', 'tel'].includes(element.type)
  const labelText = label => {
    if (!label || !visible(label)) return ''
    const walk = label.ownerDocument.createTreeWalker(label, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, node =>
      node.nodeType === Node.ELEMENT_NODE
        && (node.matches('input,select,textarea,button,[contenteditable],script,style,noscript,template,iframe') || !exposed(node))
        ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT)
    let text = ''
    let count = 0
    for (let node = walk.nextNode(); node && ++count <= 64 && text.length <= 4096; node = walk.nextNode()) {
      if (node.nodeType === Node.TEXT_NODE) text += ' ' + node.textContent.slice(0, 4097)
    }
    return text.trim()
  }
  const search = (root, owner) => {
    const walk = root.createTreeWalker(root.body || root.documentElement, NodeFilter.SHOW_ELEMENT)
    for (let element = walk.currentNode; element; element = walk.nextNode()) {
      if (++scanned > 5000 || characters >= 100_000) { truncated = true; break }
      if (element.localName === 'iframe') {
        if (owner || typeof command.frameOwner !== 'function') continue
        if (frames.length < 4) {
          const frame = command.frameOwner(element)
          if (frame) frames.push(frame)
        } else truncated = true
        continue
      }
      const field = owner && frameField(element)
      if (element.closest('script,style,noscript,template,option,[type=password],[type=hidden]')
        || !field && element.closest('textarea,select') || !visible(element)) continue
      let direct = ''
      let children = 0
      for (let child = field ? null : element.firstChild; child; child = child.nextSibling) {
        if (++children > 64 || direct.length > 4096) { truncated = true; break }
        if (child.nodeType === Node.TEXT_NODE) direct += ' ' + child.textContent.slice(0, 4097)
      }
      const labels = field ? labelText(element.labels?.[0]) : undefined
      const label = (element.getAttribute('aria-label') || labels || element.getAttribute('placeholder') || '').slice(0, 4097)
      const original = (label + ' ' + direct).trim().replace(/\s+/g, ' ')
      if (!original) continue
      const text = original.slice(0, Math.min(4096, 100_000 - characters))
      characters += text.length
      if (text.length < original.length) truncated = true
      const found = pattern ? text.search(pattern) : text.toLowerCase().indexOf(needle)
      if (found < 0) continue
      if (owner) iframeMatch = true
      let ref
      if (field) {
        let frame = state.frames.get(owner.owner)
        if (!frame) {
          frame = { scope: owner, changed: false }
          frame.observer = new MutationObserver(() => { frame.changed = true; frame.observer.disconnect() })
          frame.observer.observe(root, { subtree: true, childList: true, characterData: true, attributes: true })
          state.frames.set(owner.owner, frame)
        }
        ref = `e${command.document}i${++state.next}`
        state.refs.set(ref, { frame, element, control: command.controlRevision })
      } else if (!owner) {
        ref = `e${command.document}f${++state.next}`
        state.refs.set(ref, element)
      }
      const start = Math.max(0, found - 80)
      const snippet = (start ? '…' : '') + text.slice(start, start + 200) + (start + 200 < text.length ? '…' : '')
      matches.push(`${ref ? `[ref=${ref}]` : ''}<${element.localName.slice(0, 32)}>${owner ? ' (iframe)' : ''} ${snippet}`)
      if (matches.length === 20) { truncated = true; break }
    }
  }
  search(document)
  for (const frame of frames) {
    if (matches.length >= 20 || scanned >= 5000 || characters >= 100_000) { truncated = true; break }
    search(frame.child, frame)
  }
  const scope = frames.length ? 'Document and same-origin iframes' : 'Top document'
  const guidance = iframeMatch
    ? ' Use iframe refs for type, select-option or form fill. Other iframe matches are read-only.'
    : ''
  return { success: true, message: `${scope} ${command.document}: ${matches.length} matching nodes${truncated ? ' (search truncated; narrow the query)' : ''}.\n`
    + (matches.length ? matches.join('\n') + '\nUse observed refs as targets. Find again after the page changes.' + guidance : 'No visible matching text within the searched region.') }
})
