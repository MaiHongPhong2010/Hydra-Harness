(command => {
  const key = '__hydraBrowserClick'
  const state = globalThis[key]
  if (command.clear) { delete globalThis[key]; return { success: true } }
  const element = state?.element
  const fail = message => ({ success: false, message })
  if (!state || state.document !== command.document || !element?.isConnected
    || element.matches(':disabled') || element.hidden || element.getAttribute('aria-disabled') === 'true') {
    return fail('The click target changed. Observe the page again.')
  }
  const fill = globalThis.__hydraBrowserFill
  if (fill?.element === element && (fill.document !== command.document || element.type !== fill.type || element.checked !== fill.before)) {
    return fail('The checked field changed before input. Observe the page again.')
  }
  const rect = element.getBoundingClientRect()
  const style = getComputedStyle(element)
  const hit = document.elementFromPoint(state.x, state.y)
  if (rect.width <= 0 || rect.height <= 0 || style.visibility !== 'visible' || style.display === 'none'
    || !(state.x >= rect.left && state.x < rect.right && state.y >= rect.top && state.y < rect.bottom)
    || !(hit === element || element.contains(hit))) {
    return fail('The click target moved or is covered. Observe the page again.')
  }
  return { success: true }
})
