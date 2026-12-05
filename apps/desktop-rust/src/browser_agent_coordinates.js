(function (point) {
  const fail = message => ({ success: false, message })
  const element = this instanceof Element ? this : this.parentElement
  if (![point.x, point.y].every(Number.isFinite) || point.x < 0 || point.y < 0
    || point.x >= innerWidth || point.y >= innerHeight) return fail('Choose coordinates inside the current Browser viewport.')
  if (!element?.isConnected || element.ownerDocument !== document) return fail('The coordinate target changed. Observe the page again.')
  const fileInput = node => node instanceof HTMLInputElement && node.type === 'file'
  let target = element
  while (target) {
    if (target.matches(':disabled,[aria-disabled=true],[hidden],[aria-hidden=true],iframe,frame,object,embed')) {
      return fail('Choose an enabled target in the main Browser document.')
    }
    if (fileInput(target) || fileInput(target.closest('label')?.control)) return fail('File selection is unavailable. Use the approved upload tool.')
    const root = target.getRootNode()
    target = target.parentElement ?? (root instanceof ShadowRoot ? root.host : null)
  }
  target = element
  for (;;) {
    const rect = target.getBoundingClientRect()
    const style = getComputedStyle(target)
    const root = target.getRootNode()
    const hit = root.elementFromPoint?.(point.x, point.y)
    if (rect.width <= 0 || rect.height <= 0 || style.visibility !== 'visible' || style.display === 'none'
      || !hit || !(hit === target || target.contains(hit))) return fail('The coordinate target moved or is covered. Observe the page again.')
    if (root === document) return { success: true }
    if (!(root instanceof ShadowRoot)) return fail('The coordinate target changed. Observe the page again.')
    target = root.host
  }
})
