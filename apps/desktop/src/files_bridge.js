{
  const files = (workspaceId, kind, args = {}) => window.__TAURI_INTERNALS__.invoke('files_operation', {
    workspaceId, request: { kind, ...args },
  })
  Object.defineProperty(window, 'hydraFiles', { value: Object.freeze({
    root: workspaceId => files(workspaceId, 'root'),
    list: (path, workspaceId) => files(workspaceId, 'list', { path }),
    search: (query, workspaceId) => files(workspaceId, 'search', { query }),
    read: (path, workspaceId) => files(workspaceId, 'read', { path }),
    create: (parentPath, name, entryKind, workspaceId) => files(workspaceId, 'create', { parentPath, name, entryKind }),
    rename: (path, newName, workspaceId) => files(workspaceId, 'rename', { path, newName }),
    move: (path, destinationDirectory, workspaceId) => files(workspaceId, 'move', { path, destinationDirectory }),
    delete: (path, workspaceId) => files(workspaceId, 'delete', { path }),
    save: (path, content, expectedVersion, workspaceId) => files(workspaceId, 'save', { path, content, expectedVersion }),
    format: (path, content, workspaceId) => files(workspaceId, 'format', { path, content }),
    openSystem: (path, workspaceId) => files(workspaceId, 'openSystem', { path }),
    reveal: (path, workspaceId) => files(workspaceId, 'reveal', { path }),
  }) })
}
