((execute, expectedUrl) => {
  const owned = document
  const root = document.documentElement
  if (location.href !== expectedUrl || document.readyState !== 'complete') return null
  return command => {
    if (document !== owned || document.documentElement !== root || location.href !== expectedUrl
      || document.readyState !== 'complete') {
      return { success: false, message: 'The iframe document changed. Observe the page again.' }
    }
    return execute(command)
  }
})
