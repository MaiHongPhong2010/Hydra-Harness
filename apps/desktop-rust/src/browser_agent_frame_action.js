((execute, expectedUrl, expectedOrigin, find) => {
  const owned = document
  const root = document.documentElement
  const editorState = {}
  const current = () => document === owned && document.documentElement === root && location.href === expectedUrl
    && (expectedOrigin === undefined || globalThis.origin === expectedOrigin) && document.readyState === 'complete'
  if (!current()) return null
  return command => {
    if (!current()) {
      return { success: false, message: 'The iframe document changed. Observe the page again.' }
    }
    return execute({ ...command, editorState, frameCurrent: current, find })
  }
})
