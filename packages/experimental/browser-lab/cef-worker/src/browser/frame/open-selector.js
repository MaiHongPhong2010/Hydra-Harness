function uniqueOpenSelector(selector) {
  let element = null
  const roots = [document]
  for (const root of roots) {
    const matches = root.querySelectorAll(selector)
    if (matches.length > 1 || (matches.length === 1 && element !== null)) return { ambiguous: true, element: null }
    if (matches.length === 1) element = matches[0]
    const nodes = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT)
    for (let node = nodes.nextNode(); node; node = nodes.nextNode()) {
      if (node.shadowRoot) roots.push(node.shadowRoot)
    }
  }
  return { ambiguous: false, element }
}
