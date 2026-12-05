(() => {
  let pending = Promise.resolve()
  const invoke = value => window.__TAURI_INTERNALS__.invoke('native_browser', { request: value })
  const request = value => {
    // Rust must revoke the Agent before a pending observation can return.
    if (value.kind === 'agentPaused' && value.paused === true) return invoke(value)
    const next = pending.then(() => invoke(value))
    pending = next.then(() => undefined, () => undefined)
    return next
  }
  const annotationEvent = 'hydra:native-browser-annotation'
  Object.defineProperty(window, 'hydraBrowser', { value: Object.freeze({
    request,
    ...(typeof browserSiteSettings !== 'undefined' && browserSiteSettings ? {
      siteSettings: Object.freeze({
        list: () => invoke({ kind: 'sites' }),
        save: site => invoke({ kind: 'setSite', site }),
        remove: origin => invoke({ kind: 'removeSite', origin }),
      }),
    } : {}),
    ...(typeof browserAgentDrops !== 'undefined' && browserAgentDrops ? { agentDrops: true } : {}),
    ...(typeof browserAgentUploads !== 'undefined' && browserAgentUploads ? { agentUploads: true } : {}),
    ...(typeof browserCdpDiagnostics !== 'undefined' && browserCdpDiagnostics ? { agentCdpDiagnostics: true } : {}),
    ...(typeof browserPageControls !== 'undefined' && browserPageControls ? { pageControls: true } : {}),
    ...(typeof browserKeyboardShortcuts !== 'undefined' && browserKeyboardShortcuts ? { keyboardShortcuts: true } : {}),
    ...(typeof browserSession !== 'undefined' && browserSession ? {
      bindSession: session => request({ kind: 'bindSession', session }),
    } : {}),
    ...(typeof browserAutofill !== 'undefined' && browserAutofill ? {
      autofill: Object.freeze({
        status: () => invoke({ kind: 'autofill', request: { operation: 'status' } }),
        logins: () => invoke({ kind: 'autofill', request: { operation: 'listLogins' } }),
        saveLogin: login => invoke({ kind: 'autofill', request: { operation: 'saveLogin', login } }),
        removeLogin: id => invoke({ kind: 'autofill', request: { operation: 'removeLogin', id } }),
        contacts: () => invoke({ kind: 'autofill', request: { operation: 'listContacts' } }),
        getContact: id => invoke({ kind: 'autofill', request: { operation: 'getContact', id } }),
        saveContact: contact => invoke({ kind: 'autofill', request: { operation: 'saveContact', contact } }),
        removeContact: id => invoke({ kind: 'autofill', request: { operation: 'removeContact', id } }),
      }),
    } : {}),
    ...(typeof browserData !== 'undefined' && browserData ? {
      data: Object.freeze({
        scopes: Object.freeze(['all', 'history', 'site-data', 'cache', 'downloads']),
        clear: scope => request({ kind: 'clearData', scope }),
      }),
    } : {}),
    ...(typeof browserAnnotation !== 'undefined' && browserAnnotation ? {
      annotations: Object.freeze({
        begin: tab => request({ kind: 'beginAnnotation', tab }),
        quick: ticket => request({ kind: 'quickAnnotation', ticket }),
        poll: ticket => request({ kind: 'pollAnnotation', ticket }),
        cancel: ticket => request({ kind: 'cancelAnnotation', ticket }),
        deliver: annotation => window.dispatchEvent(new CustomEvent(annotationEvent, { detail: annotation })),
      }),
      onAnnotation(listener) {
        const receive = event => listener(event.detail)
        window.addEventListener(annotationEvent, receive)
        return () => window.removeEventListener(annotationEvent, receive)
      },
    } : {}),
    ...(typeof browserDownloads !== 'undefined' && browserDownloads ? {
      downloadManagement: Object.freeze({
        pickDownloadDirectory: () => invoke({ kind: 'pickDownloadDirectory' }),
        downloads: () => invoke({ kind: 'downloads' }),
        openDownload: id => invoke({ kind: 'openDownload', id }),
        revealDownload: id => invoke({ kind: 'revealDownload', id }),
        removeDownload: id => invoke({ kind: 'removeDownload', id }),
        clearDownloads: () => invoke({ kind: 'clearDownloads' }),
      }),
    } : {}),
    openLink: url => request({ kind: 'openLink', url }).then(state => state !== null),
    setControlsFocus: focused => browserManagement ? request({ kind: 'focusControls', focused }) : Promise.resolve(),
    setBounds: bounds => {
      void request({ kind: 'bounds', bounds })
        .catch(error => console.warn('Hydra browser placement:', error))
    },
    ...(typeof browserHistory !== 'undefined' && browserHistory ? {
      history: Object.freeze({
        list: () => invoke({ kind: 'visits' }),
        open: id => request({ kind: 'openVisit', id }).then(() => {
          window.dispatchEvent(new Event('hydra:open-native-browser'))
        }),
        remove: id => invoke({ kind: 'removeVisit', id }),
        clear: () => invoke({ kind: 'clearVisits' }),
      }),
    } : {}),
    ...(typeof browserBookmarks !== 'undefined' && browserBookmarks ? {
      bookmarks: () => invoke({ kind: 'bookmarks' }),
      removeBookmark: id => invoke({ kind: 'removeBookmark', id }),
    } : {}),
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
