(command => {
  const key = '__hydraBrowserFind'
  let state = globalThis[key]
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
    const next = state?.next || 0
    state = { document: command.document, url: location.href, next, refs: new Map(), feedback: new WeakSet() }
    const feedback = globalThis.__hydraAgentFeedback?.host
    if (feedback) state.feedback.add(feedback)
    state.observer = new MutationObserver(records => { if (changed(records)) state.refs.clear() })
    state.observer.observe(document.documentElement, { subtree: true, childList: true, characterData: true, attributes: true })
    globalThis[key] = state
  }
  if (state.url !== location.href || changed(state.observer.takeRecords())) {
    state.refs.clear()
    state.url = location.href
  }
  if (command.method === 'resolve_find') {
    const element = state.refs.get(command.target)
    return element?.isConnected ? element : undefined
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
  state.refs.clear()
  const visible = element => {
    for (let ancestor = element; ancestor; ancestor = ancestor.parentElement) {
      const style = getComputedStyle(ancestor)
      if (ancestor.hidden || ancestor.getAttribute('aria-hidden') === 'true'
        || style.display === 'none' || style.visibility !== 'visible' || style.opacity === '0') return false
    }
    const rect = element.getBoundingClientRect()
    return rect.width > 0 && rect.height > 0
  }
  const matches = []
  let scanned = 0
  let characters = 0
  let truncated = false
  const walk = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_ELEMENT)
  for (let element = walk.currentNode; element; element = walk.nextNode()) {
    if (++scanned > 5000 || characters >= 100_000) { truncated = true; break }
    if (element.closest('script,style,noscript,template,textarea,select,option,[type=password],[type=hidden]') || !visible(element)) continue
    let direct = ''
    let children = 0
    for (let child = element.firstChild; child; child = child.nextSibling) {
      if (++children > 64 || direct.length > 4096) { truncated = true; break }
      if (child.nodeType === Node.TEXT_NODE) direct += ' ' + child.textContent.slice(0, 4097)
    }
    const label = (element.getAttribute('aria-label') || element.getAttribute('placeholder') || '').slice(0, 4097)
    const original = (label + ' ' + direct).trim().replace(/\s+/g, ' ')
    if (!original) continue
    const text = original.slice(0, Math.min(4096, 100_000 - characters))
    characters += text.length
    if (text.length < original.length) truncated = true
    const found = pattern ? text.search(pattern) : text.toLowerCase().indexOf(needle)
    if (found < 0) continue
    const ref = `e${command.document}f${++state.next}`
    state.refs.set(ref, element)
    const start = Math.max(0, found - 80)
    const snippet = (start ? '…' : '') + text.slice(start, start + 200) + (start + 200 < text.length ? '…' : '')
    matches.push(`[ref=${ref}]<${element.localName.slice(0, 32)}> ${snippet}`)
    if (matches.length === 20) { truncated = true; break }
  }
  return { success: true, message: `Top document ${command.document}: ${matches.length} matching nodes${truncated ? ' (search truncated; narrow the query)' : ''}.\n`
    + (matches.length ? matches.join('\n') + '\nUse the observed ref as target. Find again after the page changes.' : 'No visible matching text within the searched region.') }
})
