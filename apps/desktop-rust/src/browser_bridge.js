(() => {
  let pending = Promise.resolve()
  const invoke = value => window.__TAURI_INTERNALS__.invoke('native_browser', { request: value })
  const request = value => {
    const next = pending.then(() => invoke(value))
    pending = next.then(() => undefined, () => undefined)
    return next
  }
  Object.defineProperty(window, 'hydraBrowser', { value: Object.freeze({
    request,
    ...(typeof browserSession !== 'undefined' && browserSession ? {
      bindSession: session => request({ kind: 'bindSession', session }),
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
