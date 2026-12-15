{
  const invoke = request => window.__TAURI_INTERNALS__.invoke('desktop_environment', { request })
  Object.defineProperty(window, 'hydraDesktopEnvironment', { value: Object.freeze({
    status: () => invoke({ kind: 'status' }),
    select: value => invoke({ kind: 'select', value }),
  }) })
}
