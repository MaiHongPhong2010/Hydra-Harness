(function (selector, expectedUrl, parent = document, ownerOnly = false) {
  const resolving = expectedUrl === undefined
  const retained = this
  let owner = resolving ? selector : retained?.owner
  if (typeof selector === 'string') {
    let matches
    try { matches = parent.querySelectorAll(selector) } catch { return null }
    if (matches.length !== 1 || (!resolving && matches[0] !== owner)) return null
    owner = matches[0]
  }
  const view = parent.defaultView
  if (!view || !(owner instanceof view.HTMLIFrameElement) || !owner.isConnected || owner.ownerDocument !== parent) return null
  for (let node = owner; node; node = node.parentElement) {
    const style = view.getComputedStyle(node)
    if (node.hidden || node.inert || node.getAttribute('aria-hidden') === 'true'
      || style.display === 'none' || style.visibility !== 'visible' || style.opacity === '0') return null
  }
  const rect = owner.getBoundingClientRect()
  if (rect.width <= 0 || rect.height <= 0
    || (owner.hasAttribute('sandbox') && !owner.getAttribute('sandbox').split(/\s+/).includes('allow-same-origin'))) return null
  if (ownerOnly) return owner
  try {
    const child = owner.contentDocument
    if (!child || child.readyState !== 'complete' || child.defaultView !== owner.contentWindow) return null
    if (!resolving && (parent !== retained.parent || child !== retained.child
      || child.documentElement !== retained.root)) return null
    const url = new URL(child.location.href)
    const root = new URL(location.href)
    if (!['http:', 'https:'].includes(root.protocol) || !['http:', 'https:'].includes(url.protocol)
      || root.username || root.password || url.username || url.password || root.origin !== url.origin
      || (expectedUrl !== undefined && url.href !== expectedUrl)) return null
    return resolving ? { owner, parent, child, root: child.documentElement, url: url.href } : true
  } catch { return null }
})
