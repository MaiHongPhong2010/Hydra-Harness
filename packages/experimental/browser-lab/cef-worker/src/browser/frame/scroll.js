(function (horizontal, direction, pixels, pages, url) {
  if (url !== null && document.URL !== url) return null
  const root = document.scrollingElement
  const untargeted = this === globalThis || this === document
  const target = untargeted ? root : this
  if (!target?.isConnected || target.ownerDocument !== document) return null

  const offset = horizontal ? 'scrollLeft' : 'scrollTop'
  const size = horizontal ? 'clientWidth' : 'clientHeight'
  const extent = horizontal ? 'scrollWidth' : 'scrollHeight'
  const overflow = horizontal ? 'overflowX' : 'overflowY'
  const parent = element => element.assignedSlot ?? element.parentElement ?? element.getRootNode().host
  const scrollable = element => {
    if (element[extent] <= element[size]) return false
    const mode = getComputedStyle(element)[overflow]
    return mode === 'auto' || mode === 'scroll'
  }
  function move(element) {
    const height = element === root ? innerHeight : element.clientHeight
    const distance = direction * (pixels ?? (pages === null ? Math.max(80, height * 0.85) : pages * (untargeted ? innerHeight : height)))
    const before = element[offset]
    element.scrollBy({ left: horizontal ? distance : 0, top: horizontal ? 0 : distance, behavior: 'instant' })
    return element[offset] - before
  }

  if (!untargeted) {
    if (target === root) return move(root)
    for (let element = target; element && element !== root; element = parent(element)) {
      if (!scrollable(element)) continue
      const delta = move(element)
      if (delta !== 0) return delta
    }
    return 0
  }
  if (root[extent] > root[size]) {
    let mode = getComputedStyle(root)[overflow]
    if (mode === 'visible' && root === document.documentElement && document.body) mode = getComputedStyle(document.body)[overflow]
    if (mode !== 'hidden' && mode !== 'clip') return move(root)
  }

  function visible(element) {
    if (getComputedStyle(element).visibility !== 'visible') return false
    const rect = element.getBoundingClientRect()
    return rect.right > 0 && rect.bottom > 0 && rect.left < innerWidth && rect.top < innerHeight
  }

  let focused = document.activeElement
  while (focused?.shadowRoot?.activeElement) focused = focused.shadowRoot.activeElement
  for (let element = focused; element && element !== root; element = parent(element)) {
    if (element !== document.body && scrollable(element) && visible(element)) return move(element)
  }

  const minimum = (horizontal ? innerWidth : innerHeight) / 2
  const roots = [document]
  for (const tree of roots) {
    const nodes = document.createTreeWalker(tree, NodeFilter.SHOW_ELEMENT)
    for (let element = nodes.nextNode(); element; element = nodes.nextNode()) {
      if (element.shadowRoot) roots.push(element.shadowRoot)
      if (element === root || element === document.body) continue
      if (element[size] >= minimum && scrollable(element) && visible(element)) return move(element)
    }
  }
  return 0
})
