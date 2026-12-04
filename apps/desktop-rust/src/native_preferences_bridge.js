(() => {
  const invoke = request => window.__TAURI_INTERNALS__.invoke('native_preferences', { request })
  let context = Promise.resolve()
  let appearance = Promise.resolve()
  Object.defineProperty(window, 'hydraNativeSettings', {
    value: Object.freeze({
      applySavedPreferences,
      fields: Object.freeze([...(windowsWsl ? [] : ['terminalShell']), 'closeConfirmation', 'popoutHotkey', 'popoutStandalone']),
      status: () => invoke({ kind: 'status' }),
      configure: value => invoke({ kind: 'configure', value }),
      setContext: workspaceId => {
        context = context.then(() => invoke({ kind: 'context', workspaceId }))
          .catch(error => console.warn('Hydra workspace selection:', error))
      },
      ...(!linux && {
        openStartup: () => invoke({ kind: 'openStartup' }),
      }),
      setAppearance: preference => {
        appearance = appearance.then(() => invoke({ kind: 'appearance', preference }))
          .catch(error => console.warn('Hydra native appearance:', error))
      },
      ...((linux || nativeNotifications) && {
        notifications: Object.freeze({
          notify: request => window.__TAURI_INTERNALS__.invoke('native_notify', { request }),
          openNotificationSettings: nativeNotifications
            ? () => invoke({ kind: 'openNotificationSettings' })
            : async () => { throw new Error('Open notification permissions in your system settings') },
        }),
      }),
    }),
  })
  if (!linux) {
    window.addEventListener('keydown', event => {
      if (!event.isTrusted || event.altKey) return
      const key = event.key.toLowerCase()
      if (mac && !event.isComposing && event.ctrlKey !== event.metaKey) {
        const zoom = key === '=' || key === '+' ? 'in'
          : !event.shiftKey && key === '-' ? 'out'
          : !event.shiftKey && key === '0' ? 'reset'
          : undefined
        if (zoom !== undefined) {
          event.preventDefault()
          event.stopImmediatePropagation()
          invoke({ kind: 'zoomShortcut', action: zoom })
            .catch(error => console.warn('Hydra zoom shortcut:', error))
          return
        }
      }
      if (event.shiftKey || event.metaKey !== mac || event.ctrlKey === mac) return
      if (key !== 'w' && key !== 'q') return
      if (!mac && key === 'w' && event.target?.closest?.('[data-native-browser-shortcuts]')) return
      event.preventDefault()
      event.stopImmediatePropagation()
      if (!event.repeat) {
        invoke({ kind: 'closeShortcut', quit: key === 'q' })
          .catch(error => console.warn('Hydra close shortcut:', error))
      }
    }, true)
  }
})()
