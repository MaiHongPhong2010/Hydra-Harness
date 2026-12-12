(() => {
  const openExternal = url => window.__TAURI_INTERNALS__.invoke('open_system_link', { url })
  Object.defineProperty(window, 'hydraOpenExternal', { value: openExternal })
  if (!routeLinksInSystem) return

  const openLink = event => {
    if (!event.isTrusted || event.defaultPrevented || event.button !== (event.type === 'click' ? 0 : 1)) return
    const link = event.target instanceof Element && event.target.closest('a[href]:not([download])')
    if (!(link instanceof HTMLAnchorElement) || link.origin === location.origin
      || (link.protocol !== 'http:' && link.protocol !== 'https:')) return
    if (typeof window.hydraBrowser?.openLink === 'function' && link.closest('[data-conversation-scroll], [data-chat-anchor-key]')) return
    event.preventDefault()
    void openExternal(link.href).catch(() => window.alert('Could not open the system browser.'))
  }
  window.addEventListener('click', openLink)
  window.addEventListener('auxclick', openLink)
})()
