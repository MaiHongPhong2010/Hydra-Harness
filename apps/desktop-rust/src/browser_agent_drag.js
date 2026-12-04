(command => {
  const key = '__hydraBrowserDrag'
  const fail = message => ({ success: false, message })
  if (command.phase === 'clear') { delete globalThis[key]; return { success: true } }
  const point = element => {
    if (!element?.isConnected || element.hidden || element.getAttribute('aria-hidden') === 'true'
      || element.matches(':disabled,input[type=file]') || getComputedStyle(element).visibility !== 'visible') return
    const rect = element.getBoundingClientRect()
    if (rect.width <= 0 || rect.height <= 0) return
    const x = (Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2
    const y = (Math.max(0, rect.top) + Math.min(innerHeight, rect.bottom)) / 2
    if (x < 0 || y < 0 || x >= innerWidth || y >= innerHeight) return
    return { x, y }
  }
  const hit = (element, position) => {
    const found = document.elementFromPoint(position.x, position.y)
    return found && (found === element || element.contains(found))
  }
  if (command.phase === 'prepare') {
    delete globalThis[key]
    const base = command.document * 160
    const refs = [command.startIndex, command.endIndex]
    if (!refs.every(ref => Number.isSafeInteger(ref) && ref >= base && ref < base + 160)) {
      return fail('Observe both drag targets in the current document first.')
    }
    const [source, destination] = refs.map(ref => globalThis.__hydraBrowserElements?.[ref - base])
    if (!point(source) || !point(destination) || source === destination) return fail('Choose two different visible drag targets.')
    source.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    destination.scrollIntoView({ block: 'nearest', inline: 'nearest' })
    const start = point(source)
    const end = point(destination)
    if (!start || !end || !hit(source, start) || !hit(destination, end)) {
      return fail('Bring both uncovered drag targets into the viewport and observe them again.')
    }
    globalThis[key] = { source, destination, start, end, document: command.document }
    return { success: true, start, end }
  }
  const state = globalThis[key]
  if (!state || state.document !== command.document || !point(state.source) || !point(state.destination)) {
    return fail('The drag targets changed. Observe the page again.')
  }
  const anchored = [[state.destination, state.end]]
  if (command.phase === 'start') anchored.push([state.source, state.start])
  for (const [element, position] of anchored) {
    const current = point(element)
    if (!current || Math.abs(current.x - position.x) > 1 || Math.abs(current.y - position.y) > 1) {
      return fail('The drag targets moved. Observe the page again.')
    }
  }
  const atEnd = document.elementFromPoint(state.end.x, state.end.y)
  if ((!hit(state.destination, state.end) && !(atEnd === state.source || state.source.contains(atEnd)))
    || (command.phase === 'start' && !hit(state.source, state.start))) {
    return fail('A drag target is covered. Observe the page again.')
  }
  return { success: true }
})
