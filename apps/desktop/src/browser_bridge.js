(() => {
  let pending = Promise.resolve()
  let agentSession
  let agentSessionGeneration = 0
  const recovery = typeof browserRecovery !== 'undefined' && browserRecovery
  const invoke = value => window.__TAURI_INTERNALS__.invoke('native_browser', { request: value })
  const request = value => {
    const next = pending.then(() => invoke(value))
    pending = next.then(() => undefined, () => undefined)
    return next
  }
  const recoveryRequest = value => {
    const generation = agentSessionGeneration
    const current = () => {
      if (generation !== agentSessionGeneration) throw new Error('The current chat changed. Open Restore Agent login again.')
    }
    const next = pending.then(() => { current(); return invoke(value) }).then(result => {
      current()
      return result
    })
    pending = next.then(() => undefined, () => undefined)
    return next
  }
  const filePreview = typeof browserFilePreview !== 'undefined' && browserFilePreview
  const openFile = (path, root) => request({ kind: 'openFile', path, root }).then(state => {
    if (state === null) return false
    window.dispatchEvent(new Event('hydra:open-native-browser'))
    return true
  })
  if (filePreview) Object.defineProperty(window, 'hydraOpenBrowserFile', { value: openFile })
  Object.defineProperty(window, 'hydraBrowser', { value: Object.freeze({
    request,
    ...(filePreview ? { openFile } : {}),
    ...(typeof browserSession !== 'undefined' && browserSession ? {
      bindSession: session => {
        if (agentSession !== session) {
          agentSession = session
          agentSessionGeneration += 1
          if (recovery) window.dispatchEvent(new Event('hydra:browser-agent-session-changed'))
        }
        return request({ kind: 'bindSession', session })
      },
    } : {}),
    ...(recovery ? {
      agentProfiles: () => recoveryRequest({ kind: 'agentProfiles' }),
      selectAgentProfile: profile => recoveryRequest({ kind: 'selectAgentProfile', profile }),
    } : {}),
    openLink: url => request({ kind: 'openLink', url }).then(state => state !== null),
    setControlsFocus: focused => browserManagement ? request({ kind: 'focusControls', focused }) : Promise.resolve(),
    setBounds: bounds => {
      void request({ kind: 'bounds', bounds })
        .catch(error => console.warn('Hydra browser placement:', error))
    },
    ...(browserManagement ? {
      pickDownloadDirectory: () => invoke({ kind: 'pickDownloadDirectory' }),
      downloads: () => invoke({ kind: 'downloads' }),
      openDownload: id => invoke({ kind: 'openDownload', id }),
      removeDownload: id => invoke({ kind: 'removeDownload', id }),
      clearData: scope => invoke({ kind: 'clearData', scope }),
      clearDownloads: () => invoke({ kind: 'clearData', scope: 'downloads' }),
      visits: () => invoke({ kind: 'visits' }),
      openVisit: id => request({ kind: 'openVisit', id }).then(() => {
        window.dispatchEvent(new Event('hydra:open-native-browser'))
      }),
      removeVisit: id => invoke({ kind: 'removeVisit', id }),
      clearVisits: () => invoke({ kind: 'clearData', scope: 'history' }),
      bookmarks: () => invoke({ kind: 'bookmarks' }),
      removeBookmark: id => invoke({ kind: 'removeBookmark', id }),
    } : { basicNavigation: true }),
  }) })
})()
