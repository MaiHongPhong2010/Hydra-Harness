(event => {
  const key = '__hydraAgentFeedback'
  const previous = globalThis[key]
  const remove = () => {
    if (previous) {
      clearTimeout(previous.timer)
      previous.host.remove()
      delete globalThis[key]
    }
  }
  if (event.kind === 'clear') { remove(); return true }
  const actions = {
    click: 'Click', hover: 'Hover', type: 'Type', select: 'Select', key: 'Key',
    up: 'Scroll up', down: 'Scroll down', left: 'Scroll left', right: 'Scroll right',
  }
  const label = actions[event.kind]
  if (!label || !document.documentElement) return false
  const positioned = event.x !== undefined || event.y !== undefined
  if (positioned && (![event.x, event.y].every(Number.isFinite)
    || event.x < 0 || event.y < 0 || event.x >= innerWidth || event.y >= innerHeight)) return false
  let state = previous
  if (!state?.host.isConnected) {
    remove()
    const host = document.createElement('div')
    host.setAttribute('aria-hidden', 'true')
    host.dataset.hydraAgentFeedback = ''
    host.style.cssText = 'all:initial!important;position:fixed!important;inset:0 auto auto 0!important;width:0!important;height:0!important;overflow:visible!important;pointer-events:none!important;z-index:2147483647!important;'
    const shadow = host.attachShadow({ mode: 'closed' })
    const style = document.createElement('style')
    style.textContent = ':host,*{pointer-events:none!important} .marker{position:fixed;left:0;top:0;color:#1368df;pointer-events:none!important} svg{display:block;width:20px;height:24px;filter:drop-shadow(0 1px 2px #fff)} .badge{position:fixed;right:8px;top:8px;padding:3px 7px;background:#125acb;color:#fff;border:1px solid #fff;border-radius:4px;font:12px/16px system-ui,sans-serif;white-space:nowrap;pointer-events:none!important}'
    const marker = document.createElement('div')
    marker.className = 'marker'
    marker.hidden = true
    marker.innerHTML = '<svg viewBox="0 0 20 24" aria-hidden="true"><path fill="currentColor" stroke="white" d="M1 1L17 12L10 13L7 21Z"/></svg>'
    const badge = document.createElement('div')
    badge.className = 'badge'
    shadow.append(style, marker, badge)
    document.documentElement.append(host)
    state = { host, marker, badge, timer: undefined }
    globalThis[key] = state
  }
  clearTimeout(state.timer)
  state.badge.textContent = 'Agent · ' + label
  if (positioned) {
    state.marker.hidden = false
    state.marker.style.transform = `translate(${event.x}px, ${event.y}px)`
  }
  state.timer = setTimeout(() => {
    if (globalThis[key] !== state) return
    state.host.remove()
    delete globalThis[key]
  }, 1200)
  return true
})
