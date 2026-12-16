(async (root, expected, physical, realSystem, mockSystem) => {
  let stage = 'workspace setup'
  const finish = error => {
    const query = new URLSearchParams({ 'files-smoke': error ? 'error' : 'ok' })
    if (error) query.set('detail', stage + ': ' + String(error.message ?? error))
    location.replace('/?' + query)
  }
  const require = (condition, message) => { if (!condition) throw new Error(message) }
  const rpc = async (method, payload) => {
    const rpcId = 'desktop-files-parity'
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId, method, payload }),
    })
    const reply = await response.json()
    require(response.ok && reply.rpcId === rpcId && reply.result?.ok, method + ' failed')
    return reply.result.value
  }
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 120; attempt++) {
      const result = await probe()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const dismissSetup = () => {
    const dialogs = Array.from(document.querySelectorAll('[role="dialog"][aria-modal="true"]'))
    const dialog = dialogs.at(-1)
    if (!dialog) return false
    const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
    const label = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : undefined
    if (!label) return false
    Array.from(dialog.querySelectorAll('button')).find(node => node.textContent.trim() === label)?.click()
    return true
  }
  const click = async (label, scope = document) => {
    const button = await until(label, () => !dismissSetup() && scope.querySelector('button[aria-label="' + label + '"]:not(:disabled)'))
    button.click()
  }
  const input = label => document.querySelector('[aria-label="' + label + '"]')
  const fill = async (label, value) => {
    const control = await until(label, () => input(label))
    const prototype = control instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(control, value)
    control.dispatchEvent(new Event('input', { bubbles: true }))
  }
  const row = name => Array.from(document.querySelectorAll('[aria-label="Workspace files"] button'))
    .find(node => node.textContent.trim() === name)
  const editor = () => document.querySelector('[aria-label="File editor"]')
  const tab = name => Array.from(editor()?.querySelectorAll('[role="tab"]') ?? [])
    .find(node => node.textContent.trim().replace(/●$/, '') === name)
  const slash = path => path?.replaceAll('\\', '/')
  const relative = path => slash(path).slice(root.length + 1)
  const rejected = promise => promise.then(() => false, () => true)
  const transcript = {}
  try {
    const url = new URL(location.href)
    const api = window.hydraFiles
    require(api, 'the main window has no Files bridge')
    if (!url.searchParams.has('files-smoke')) {
      const { workspace } = await rpc('workspace.create', { path: root })
      const session = await rpc('session.create', { workspaceId: workspace.workspaceId })
      url.searchParams.set('session', session.sessionId)
      url.searchParams.set('files-smoke', 'fixture')
      location.replace(url)
      return
    }
    const { items } = await rpc('workspace.list', {})
    const workspaceId = items.find(item => item.path === root)?.workspaceId
    require(workspaceId, 'workspace was not registered')
    await until('main renderer', () => !dismissSetup() && input('Toggle right panel'))
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', code: 'KeyP', ctrlKey: true, cancelable: true }))
    await until('Files workspace root', () => document.querySelector('[data-files-root]')?.getAttribute('data-files-root') === root)
    const contextAction = async (name, action) => {
      const control = await until(name, () => row(name))
      control.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, clientX: 400, clientY: 200 }))
      const menuItem = await until(action, () => Array.from(document.querySelectorAll('[aria-label="File options"] [role="menuitem"]'))
        .find(button => button.textContent.trim() === action && !button.disabled))
      menuItem.click()
    }
    const createFile = async (parent, name) => {
      await contextAction(parent, 'New File')
      await fill('New file name', name)
      await click('Create file')
      await until('created editor', () => input('Editor for ' + name))
    }
    const save = async (path, content) => {
      await click('Save', editor())
      await until('save committed', () => editor()?.querySelector('[aria-label="Unsaved changes"]') === null)
      require((await api.read(path, workspaceId)).content === content, 'saved content differs for ' + relative(path))
    }
    const rename = async (name, target) => {
      await contextAction(name, 'Rename')
      await fill('Rename ' + name, target)
      await click('Confirm rename')
    }

    stage = 'file creation and formatting'
    await createFile('files-src', 'a.ts')
    const a = await api.read(root + '/files-src/a.ts', workspaceId)
    require(await rejected(api.read(root + '/a.ts', workspaceId)), 'context Create used the wrong parent')
    transcript.contextCreate = relative(a.path)
    await fill('Editor for a.ts', 'const     formatted=1')
    await click('Format', editor())
    await until('formatted TypeScript', () => input('Editor for a.ts')?.value === 'const formatted = 1;\n')
    await save(a.path, 'const formatted = 1;\n')

    stage = 'rename and move open documents'
    await fill('Editor for a.ts', 'renamed draft\n')
    await rename('files-src', 'files-renamed')
    const renamed = root + '/files-renamed/a.ts'
    await until('renamed folder tab', () => slash(tab('a.ts')?.title) === slash(renamed))
    transcript.folderRename = relative(tab('a.ts').title)
    await save(renamed, 'renamed draft\n')
    const source = await until('rename result row', () => row('files-renamed'))
    const target = await until('move target row', () => row('files-target'))
    await fill('Editor for a.ts', 'moved draft\n')
    let trustedDrag = false
    let trustedDrop = false
    if (physical) {
      stage = 'physical drag with a dirty editor'
      source.addEventListener('dragstart', event => { trustedDrag = event.isTrusted }, { once: true })
      target.addEventListener('drop', event => { trustedDrop = event.isTrusted }, { once: true })
      // A narrow Files panel stacks the editor below a scrolling tree.
      target.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' })
      const center = element => {
        const { left, top, width, height } = element.getBoundingClientRect()
        return [left + width / 2, top + height / 2].map(Math.round)
      }
      const points = await until('both folder rows reachable by pointer', () => {
        const start = center(source)
        const end = center(target)
        return source.contains(document.elementFromPoint(...start)) && target.contains(document.elementFromPoint(...end))
          && [...start, ...end]
      })
      document.title = 'hydra files smoke drag ' + points.join(',')
    } else {
      const transfer = new DataTransfer()
      source.dispatchEvent(new DragEvent('dragstart', { bubbles: true, dataTransfer: transfer }))
      target.dispatchEvent(new DragEvent('drop', { bubbles: true, dataTransfer: transfer }))
    }
    const moved = root + '/files-target/files-renamed'
    await until('moved folder tab', () => slash(tab('a.ts')?.title) === slash(moved) + '/a.ts')
    require(!physical || trustedDrag && trustedDrop, 'the WebView did not receive trusted drag and drop events')
    transcript.folderMove = relative(tab('a.ts').title)
    require(input('Editor for a.ts')?.value === 'moved draft\n'
      && tab('a.ts')?.querySelector('[title="Unsaved changes"]'), 'the move discarded the unsaved draft')
    require((await api.read(moved + '/a.ts', workspaceId)).content === 'renamed draft\n', 'moving the folder implicitly saved the draft')
    require(await rejected(api.read(renamed, workspaceId)), 'the original file path survived the folder move')
    await save(moved + '/a.ts', 'moved draft\n')
    if (!row('a.ts')) row('files-target').click()
    if (!row('a.ts')) {
      const folder = await until('moved folder row', () => row('files-renamed'))
      if (!row('a.ts')) folder.click()
    }
    await rename('a.ts', 'b.ts')
    await until('renamed file tab', () => slash(tab('b.ts')?.title) === slash(moved) + '/b.ts')
    transcript.fileRename = relative(tab('b.ts').title)
    await fill('Editor for b.ts', 'file renamed draft\n')
    await save(moved + '/b.ts', 'file renamed draft\n')

    stage = 'partial Save All'
    await createFile('files-renamed', 'c.ts')
    await fill('Editor for c.ts', 'second draft\n')
    tab('b.ts').click()
    await fill('Editor for b.ts', 'first saved\n')
    const c = await api.read(moved + '/c.ts', workspaceId)
    await api.save(c.path, 'external edit\n', c.version, workspaceId)
    await click('Save all files')
    await until('Save All conflict', () => editor()?.querySelector('[role="alert"]')?.textContent.includes('file changed since it was opened'))
    transcript.partialSave = {
      firstDirty: Boolean(tab('b.ts')?.querySelector('[title="Unsaved changes"]')),
      secondDirty: Boolean(tab('c.ts')?.querySelector('[title="Unsaved changes"]')),
      firstDisk: (await api.read(moved + '/b.ts', workspaceId)).content,
      secondDisk: (await api.read(moved + '/c.ts', workspaceId)).content,
    }

    stage = 'confinement, search and system handoff'
    const outside = root.slice(0, slash(root).lastIndexOf('/')) + '/outside'
    const checks = await Promise.all([
      rejected(api.move(root, moved, workspaceId)),
      rejected(api.move(moved, moved, workspaceId)),
      rejected(api.move(moved + '/b.ts', outside, workspaceId)),
      rejected(api.move(outside + '/outside-only.txt', root, workspaceId)),
      rejected(api.move(moved + '/b.ts', moved + '/c.ts', workspaceId)),
      rejected(api.rename(moved + '/b.ts', 'c.ts', workspaceId)),
      rejected(api.delete(root, workspaceId)),
    ])
    require(checks.every(Boolean), 'a forbidden move, rename or delete succeeded')
    transcript.confined = checks.length
    require(JSON.stringify(transcript) === JSON.stringify(expected), 'Electron transcript differs ' + JSON.stringify(transcript))
    require(await rejected(api.root()), 'unscoped Files root was accepted')
    require(await rejected(api.read(root + '/outside-link/outside-only.txt', workspaceId)), 'read followed an outside link')
    require(await rejected(api.create(root + '/outside-link', 'escaped.txt', 'file', workspaceId)), 'create followed an outside link')
    require((await api.search('outside-only', workspaceId)).length === 0, 'search followed an outside link')
    require(slash((await api.search('FILES-RENAMED/B.TS', workspaceId))[0]?.path) === slash(moved) + '/b.ts',
      'case-insensitive relative search missed a file')
    if (realSystem) {
      stage = 'system default app'
      document.title = 'hydra files smoke open'
      await api.openSystem(root + '/system target.txt', workspaceId)
      stage = 'file manager selection'
      document.title = 'hydra files smoke reveal'
      await contextAction('system target.txt', 'Reveal in Explorer')
    } else if (mockSystem) {
      await api.openSystem(moved + '/b.ts', workspaceId)
      await api.reveal(moved + '/b.ts', workspaceId)
    }
    require(await rejected(api.openSystem(outside + '/outside-only.txt', workspaceId)), 'system opener accepted an outside file')

    stage = 'delete and file encoding'
    const previousConfirm = window.confirm
    try {
      window.confirm = () => true
      await contextAction('c.ts', 'Delete')
    } finally {
      window.confirm = previousConfirm
    }
    await until('delete committed', () => rejected(api.read(c.path, workspaceId)))
    await api.delete(root + '/delete-tree', workspaceId)
    require(await rejected(api.list(root + '/delete-tree', workspaceId)), 'directory deletion did not remove the tree')
    const bom = await api.read(root + '/bom-crlf.txt', workspaceId)
    require(bom.content === 'one\ntwo\n', 'editor did not normalize the BOM and line endings')
    await api.save(bom.path, 'one\ntwo\nthree\n', bom.version, workspaceId)
    finish()
  } catch (error) {
    finish(error)
  }
})
