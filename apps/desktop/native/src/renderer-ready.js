(() => {
  const ready = () => {
    const root = document.getElementById('root')
    if (root?.firstElementChild === null || root === null) return false
    window.ipc.postMessage('hydra-desktop:renderer-ready')
    return true
  }
  if (ready()) return
  const observer = new MutationObserver(() => {
    if (ready()) observer.disconnect()
  })
  observer.observe(document, { childList: true, subtree: true })
})()
