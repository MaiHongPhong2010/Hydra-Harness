(command => {
  const scoped = command.method === 'find_frame_text' || command.method === 'resolve_scoped_find'
  const key = '__hydraBrowserFind'
  const scopedKey = '__hydraScopedFrameFind'
  let state = globalThis[key]
  const clear = () => {
    state.refs.clear()
    for (const frame of state.frames) frame.observer.disconnect()
    state.frames.length = 0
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
  if (!scoped && (!state || state.document !== command.document)) {
    state?.observer.disconnect()
    if (state) clear()
    const next = state?.next || 0
    state = { document: command.document, url: location.href, next, refs: new Map(), frames: [], feedback: new WeakSet() }
    const feedback = globalThis.__hydraAgentFeedback?.host
    if (feedback) state.feedback.add(feedback)
    state.observer = new MutationObserver(records => { if (changed(records)) clear() })
    state.observer.observe(document, { subtree: true, childList: true, characterData: true, attributes: true })
    globalThis[key] = state
  }
  if (!scoped && (state.url !== location.href || changed(state.observer.takeRecords()))) {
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
  if (command.method === 'resolve_scoped_find') {
    const observation = globalThis[scopedKey]
    const element = observation?.refs.get(command.target)
    if (!element) return undefined
    const current = beforeWrite => {
      if (globalThis[scopedKey] !== observation || observation.root !== document.documentElement
        || observation.url !== location.href || element.ownerDocument !== document || !element.isConnected) return false
      if (beforeWrite && observation.observer.takeRecords().length) {
        observation.changed = true
        observation.observer.disconnect()
      }
      return !beforeWrite || !observation.changed && visible(element)
    }
    return current(true) ? { element, current } : undefined
  }
  if (command.method === 'resolve_find') {
    const element = state.refs.get(command.target)
    return element?.isConnected ? element : undefined
  }
  if (command.method === 'resolve_frame_find') {
    const field = state.refs.get(command.target)
    if (!field?.frame || typeof command.frameOwner !== 'function') return undefined
    const { frame, element, control } = field
    const current = beforeWrite => {
      if (control !== command.controlRevision || location.href !== state.url || !element.isConnected
        || element.ownerDocument !== frame.scope.child) return false
      if (beforeWrite && changed(state.observer.takeRecords())) clear()
      for (let entry = frame; entry; entry = entry.parent) {
        const { owner, parent, url } = entry.scope
        if (command.frameOwner.call(entry.scope, owner, url, parent) !== true) return false
        if (beforeWrite) {
          if (entry.observer.takeRecords().length) entry.changed = true
          if (entry.changed) return false
        }
      }
      return !beforeWrite || state.refs.get(command.target) === field && visible(element)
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
  if (!scoped) clear()
  const matches = []
  let scanned = 0
  let characters = 0
  let truncated = false
  let iframeMatch = false
  const frames = scoped ? [] : state.frames
  const scopedRefs = scoped ? new Map() : undefined
  const editors = '[contenteditable=""],[contenteditable=true i],[contenteditable=plaintext-only i]'
  const frameField = element => element.localName === 'textarea' || element.localName === 'select'
    || element.localName === 'input' && ['text', 'search', 'email', 'url', 'tel'].includes(element.type)
    || element.matches(editors) && !element.matches('input,textarea,select') && element.getAttribute('aria-readonly') !== 'true'
  const frameControl = element => frameField(element) || element.matches(
    'button,a[href],input:is([type=button],[type=submit],[type=reset],[type=checkbox],[type=radio]),[role=button],[role=link],[role=tab],[role=menuitem],[role=checkbox],[role=radio],[role=switch]'
  )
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
  const search = (root, frame) => {
    const walk = root.createTreeWalker(root.body || root.documentElement, NodeFilter.SHOW_ELEMENT)
    for (let element = walk.currentNode; element; element = walk.nextNode()) {
      if (++scanned > 5000 || characters >= 100_000) { truncated = true; break }
      if (element.localName === 'iframe') {
        if (scoped || typeof command.frameOwner !== 'function') continue
        if (frames.length < 4) {
          const scope = command.frameOwner(element, undefined, root)
          if (scope) {
            const entry = { scope, parent: frame, changed: false }
            entry.observer = new MutationObserver(() => { entry.changed = true; entry.observer.disconnect() })
            entry.observer.observe(scope.child, { subtree: true, childList: true, characterData: true, attributes: true })
            frames.push(entry)
          }
        } else truncated = true
        continue
      }
      const iframe = scoped || Boolean(frame)
      const field = iframe && frameField(element)
      if (element.closest('script,style,noscript,template,option,[type=password],[type=hidden]')
        || !field && element.closest('textarea,select')
        || iframe && !field && element.closest(editors) || !visible(element)) continue
      const control = iframe && frameControl(element)
      let direct = ''
      let children = 0
      for (let child = control ? null : element.firstChild; child; child = child.nextSibling) {
        if (++children > 64 || direct.length > 4096) { truncated = true; break }
        if (child.nodeType === Node.TEXT_NODE) direct += ' ' + child.textContent.slice(0, 4097)
      }
      const labels = field ? labelText(element.labels?.[0]) : control ? labelText(element) : undefined
      const label = (element.getAttribute('aria-label') || labels || element.getAttribute('placeholder') || '').slice(0, 4097)
      const original = (label + ' ' + direct).trim().replace(/\s+/g, ' ')
      if (!original) continue
      const text = original.slice(0, Math.min(4096, 100_000 - characters))
      characters += text.length
      if (text.length < original.length) truncated = true
      const found = pattern ? text.search(pattern) : text.toLowerCase().indexOf(needle)
      if (found < 0) continue
      if (frame) iframeMatch = true
      let ref
      if (scoped && control && !element.matches(':disabled') && !element.readOnly && element.getAttribute('aria-disabled') !== 'true') {
        ref = `${command.refPrefix}r${scopedRefs.size + 1}`
        scopedRefs.set(ref, element)
      } else if (control && !scoped) {
        ref = `e${command.document}i${++state.next}`
        state.refs.set(ref, { frame, element, control: command.controlRevision })
      } else if (!iframe) {
        ref = `e${command.document}f${++state.next}`
        state.refs.set(ref, element)
      }
      const start = Math.max(0, found - 80)
      const snippet = (start ? '…' : '') + text.slice(start, start + 200) + (start + 200 < text.length ? '…' : '')
      matches.push(`${ref ? `[ref=${ref}]` : ''}<${element.localName.slice(0, 32)}>${frame ? ' (iframe)' : ''} ${snippet}`)
      if (matches.length === 20) { truncated = true; break }
    }
  }
  search(document)
  for (const frame of frames) {
    if (matches.length >= 20 || scanned >= 5000 || characters >= 100_000) { truncated = true; break }
    search(frame.scope.child, frame)
  }
  if (scopedRefs) {
    globalThis[scopedKey]?.observer.disconnect()
    delete globalThis[scopedKey]
    if (scopedRefs.size) {
      const observation = { refs: scopedRefs, root: document.documentElement, url: location.href, changed: false }
      observation.observer = new MutationObserver(() => {
        observation.changed = true
        observation.observer.disconnect()
      })
      observation.observer.observe(document, { subtree: true, childList: true, characterData: true, attributes: true })
      globalThis[scopedKey] = observation
    }
  }
  const scope = scoped ? `Selected iframe at ${globalThis.origin}` : frames.length ? 'Document and same-origin iframes' : 'Top document'
  const refs = scoped
    ? scopedRefs.size ? 'Use scoped refs for click, hover or supported form actions. Find again after the page changes.' : 'These scoped matches are read-only.'
    : 'Use observed refs as targets. Find again after the page changes.'
  const guidance = iframeMatch
    ? ' Use iframe refs for click, hover or supported form actions. Other iframe matches are read-only.'
    : ''
  return { success: true, message: `${scope} ${command.document}: ${matches.length} matching nodes${truncated ? ' (search truncated; narrow the query)' : ''}.\n`
    + (matches.length ? matches.join('\n') + '\n' + refs + guidance : 'No visible matching text within the searched region.') }
})
