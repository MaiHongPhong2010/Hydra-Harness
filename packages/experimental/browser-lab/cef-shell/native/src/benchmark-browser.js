(() => {
  let mounted = false
  // Benchmark sessions use a fresh workspace and its first-run app dialogs.
  const close = () => {
    const dialog = document.querySelector('[role="dialog"][aria-modal="true"]')
    const title = dialog?.getAttribute('aria-label') ?? document.getElementById(dialog?.getAttribute('aria-labelledby'))?.textContent
    const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : undefined
    if (action !== undefined) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
    if (!mounted && !dialog && document.querySelector('[aria-label="Toggle right panel"]')) {
      mounted = true
      requestAnimationFrame(() => requestAnimationFrame(() => {
        window.ipc.postMessage(JSON.stringify({ channel: 'hydra-desktop:benchmark-ready' }))
      }))
    }
  }
  const observer = new MutationObserver(close)
  observer.observe(document, { childList: true, subtree: true })
  close()
  setTimeout(() => observer.disconnect(), 15_000)
})()
