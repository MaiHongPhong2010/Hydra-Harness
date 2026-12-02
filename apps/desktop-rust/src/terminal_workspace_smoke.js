(async (root, expected, reopening, physical) => {
  let stage = 'workspace registration'
  const finish = error => {
    const query = new URLSearchParams({ 'terminal-smoke': error === undefined ? 'ok' : 'error' })
    if (error !== undefined) query.set('detail', stage + ': ' + String(error.message ?? error))
    location.replace('/?' + query)
  }
  const require = (condition, message) => { if (!condition) throw new Error(message) }
  const rpc = async (method, payload) => {
    const rpcId = 'desktop-terminal-parity'
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId, method, payload }),
    })
    const reply = await response.json()
    require(response.ok && reply.rpcId === rpcId && reply.result?.ok,
      method + ' failed (' + (reply.result?.error?.code ?? response.status) + ')')
    return reply.result.value
  }
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 100; attempt++) {
      const value = await probe()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const bottom = 'section[aria-label="Terminal"]'
  const right = 'section[aria-label="Right panel"]'
  const click = async (label, scope) => {
    const button = await until(label, () =>
      (scope === undefined ? document : document.querySelector(scope))?.querySelector('button[aria-label="' + label + '"]'))
    button.click()
  }
  const buttonText = (scope, text) => Array.from(scope?.querySelectorAll('button') ?? [])
    .find(button => button.textContent.trim() === text && !button.disabled)
  const clickWorkspace = button => {
    if (!physical) {
      button.click()
      return Promise.resolve()
    }
    const { left, top, width, height } = button.getBoundingClientRect()
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error('did not receive a physical click on ' + button.textContent.trim())), 5000)
      button.addEventListener('click', event => {
        clearTimeout(timeout)
        if (event.isTrusted) resolve()
        else reject(new Error('workspace click was synthetic'))
      }, { once: true })
      document.title = `hydra workspace click ${Math.round(left + width / 2)},${Math.round(top + height / 2)}`
    })
  }
  const lastDialog = () => Array.from(document.querySelectorAll('[role="dialog"][aria-modal="true"]')).at(-1)
  const dismissSetup = () => {
    const dialog = lastDialog()
    if (!dialog) return false
    const label = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
    const button = label === 'Internal Testing Notice' ? 'Continue' : label === 'Settings' ? 'Close' : ''
    if (!button) return false
    buttonText(dialog, button)?.click()
    return true
  }
  const chooser = () => document.querySelector('[role="dialog"][aria-label="Select Workspace Directory"]')
  const fill = (input, value) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  }
  const typePath = async (target, dismissFirstRun = false) => {
    const path = await until('workspace directory input', () => {
      if (dismissFirstRun && dismissSetup()) return undefined
      const input = chooser()?.querySelector('input[aria-label="Edit path"]')
      if (input) return input
      if (buttonText(chooser(), 'Open')) chooser()?.querySelector('button[aria-label="Edit path"]')?.click()
      return undefined
    })
    fill(path, target)
    return path
  }
  const enterPath = async target => {
    const path = await typePath(target)
    path.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
  }
  const chooserButton = label => until(label, () => buttonText(chooser(), label))
  const waitForPath = () => until('directory listing ready', () => !chooser()?.querySelector('input[aria-label="Edit path"]') && buttonText(chooser(), 'Open'))
  const selectedTitle = () => document.querySelector('button[aria-label="Choose workspace"]')?.textContent.trim()
  const workspaceWithSession = path => until('active workspace with a session', async () => {
    const { items } = await rpc('workspace.list', {})
    const workspace = items.find(item => item.path === path)
    return selectedTitle() === workspace?.title && workspace?.sessionIds.length > 0 && workspace
  })
  const taskRoot = async () => {
    const { namespaces } = await rpc('settings.describe', {})
    return namespaces.find(item => item.ns === 'projectless-tasks')?.value.root
  }
  const taskWorkspace = async () => {
    const { sessionId } = await rpc('session.create', { projectless: true })
    const { items } = await rpc('workspace.list', {})
    const task = items.find(item => item.kind === 'task' && item.sessionIds.includes(sessionId))
    require(task, 'standalone chat has no task workspace')
    return task
  }
  const size = { cols: 80, rows: 24 }
  const api = window.hydraTerminal
  const process = id => api.list().then(items => items.find(item => item.id === id))
  const sameProcess = async (id, pid) => require((await process(id))?.pid === pid, id + ' changed process')
  const absent = id => until(id + ' shutdown', async () => !(await process(id)))
  const expectedFailure = async (promise, label) => {
    require(await promise.then(() => false, () => true), label + ' was accepted')
  }
  const output = new Map()
  const listen = id => {
    output.set(id, '')
    return api.onEvent(id, event => {
      if (event.type === 'data') output.set(id, (output.get(id) + event.data).slice(-8192))
    })
  }
  const has = (id, value) => output.get(id)?.includes(value)
  const transcript = []
  const cwd = async (id, name = '.') => {
    await until(id, () => process(id))
    const path = name === '.' ? root : root + '/' + name
    api.write(id, 'printf "HYDRA_CWD:%s\\n" "$PWD"\r')
    await until(id + ' cwd', () => has(id, 'HYDRA_CWD:' + path + '\r\n'))
    transcript.push({ terminal: id, cwd: name })
  }
  try {
    const url = new URL(location.href)
    const names = ['workspace B', 'workspace C']
    const newFolder = 'workspace created by chooser'
    const tasks = root + '/task folders'
    if (reopening) {
      stage = 'reopen persisted workspace and task root'
      const workspace = await workspaceWithSession(root + '/' + newFolder)
      require(workspace.sessionIds.length === 1, 'reopening replaced an existing blank session')
      require(await taskRoot() === tasks, 'the new task root was lost after restart')
      finish()
      return
    }
    if (!url.searchParams.has('terminal-smoke')) {
      for (const name of names) await rpc('workspace.create', { path: root + '/' + name })
      url.searchParams.set('terminal-smoke', 'fixture')
      location.replace(url)
      return
    }
    await until('renderer', () => !dismissSetup() && document.querySelector('button[aria-label="Toggle bottom terminal"]'))
    await click('Add workspace')
    await until('workspace directory chooser', chooser)
    stage = 'open a typed workspace path'
    await typePath(root, true)
    const openExisting = await chooserButton('Open')
    await clickWorkspace(openExisting)
    stage = 'workspace selected and session attached'
    const workspace = await workspaceWithSession(root)
    const workspaceId = workspace.workspaceId
    const { items } = await rpc('workspace.list', {})
    const other = names.map(name => ({ name, id: items.find(item => item.path === root + '/' + name)?.workspaceId }))
    require(other.every(workspace => workspace.id), 'fixture workspaces are not registered')
    const code = await rpc('session.create', { workspaceId: other[1].id, agentPreset: 'code' })
    require(code.agentPreset === 'code', 'Code preset did not start in the workspace')
    stage = 'workspace UI and panel lifetime'
    require(document.querySelector(right)?.hidden, 'right panel opened by default')
    for (const id of ['bottom-1-1', 'bottom-1-2', 'bottom-1-2-2', 'right', 'right-2', 'right-4-2']) listen(id)
    window.dispatchEvent(new KeyboardEvent('keydown', { key: '`', code: 'Backquote', ctrlKey: true, cancelable: true }))
    const bottomPid = (await until('bottom terminal', () => process('bottom-1-1'))).pid
    await click('Toggle bottom terminal')
    require(document.querySelector(bottom)?.hidden, 'bottom terminal did not hide')
    await sameProcess('bottom-1-1', bottomPid)
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 't', ctrlKey: true, cancelable: true }))
    await click('Terminal', right)
    const rightPid = (await until('right terminal', () => process('right'))).pid
    require(rightPid !== bottomPid && rightPid > 0 && bottomPid > 0, 'right and bottom share a process')
    await click('Toggle bottom terminal')
    await sameProcess('bottom-1-1', bottomPid)
    require(!document.querySelector(bottom)?.hidden && !document.querySelector(right)?.hidden, 'panels did not open together')
    await cwd('right')
    await cwd('bottom-1-1')
    api.write('right', "printf '__HYDRA_%s__\\n' RIGHT_ONLY\r")
    api.write('bottom-1-1', "printf '__HYDRA_%s__\\n' BOTTOM_ONLY\r")
    await until('separate output', () => has('right', '__HYDRA_RIGHT_ONLY__') && has('bottom-1-1', '__HYDRA_BOTTOM_ONLY__'))
    require(!has('right', '__HYDRA_BOTTOM_ONLY__') && !has('bottom-1-1', '__HYDRA_RIGHT_ONLY__'), 'output crossed terminals')
    stage = 'terminal theme follows the application'
    const themeColors = new Set()
    for (const preference of ['dark', 'light', 'system']) {
      const theme = (await rpc('settings.describe', {})).namespaces.find(item => item.ns === 'ui-theme')
      await rpc('settings.mutate', { ns: theme.ns, expectedRevision: theme.revision,
        ops: [{ op: 'set', path: ['preference'], value: preference }] })
      if (preference === 'system') break
      const color = await until(preference + ' terminal panels', () => {
        if (document.documentElement.style.colorScheme !== preference) return undefined
        const panels = [bottom, right].map(selector => document.querySelector(selector))
        const colors = panels.map(panel => {
          const viewport = panel?.querySelector('.xterm-viewport')
          return viewport && getComputedStyle(viewport).backgroundColor === getComputedStyle(panel).backgroundColor
            ? getComputedStyle(viewport).backgroundColor : undefined
        })
        return colors[0] && colors[0] === colors[1] ? colors[0] : undefined
      })
      themeColors.add(color)
    }
    require(themeColors.size === 2, 'terminal background stayed the same across themes')
    stage = 'tab, split and trash controls'
    await click('Terminal', right)
    await cwd('right-2')
    await click('Close Terminal 2', right)
    await absent('right-2')
    await click('New Terminal', bottom)
    await cwd('bottom-1-2')
    await click('Split Terminal', bottom + ' [role="tabpanel"]:not([hidden])')
    await cwd('bottom-1-2-2')
    await click('Close Terminal 2', bottom)
    await absent('bottom-1-2')
    await absent('bottom-1-2-2')
    await click('New Terminal', bottom)
    await until('replacement tab', () => process('bottom-1-3'))
    const active = document.querySelector(bottom + ' [role="tab"][aria-selected="true"]')
    transcript.push({ terminal: 'bottom-1-3', label: active?.textContent.trim() })
    await until('trash control', () => document.querySelector(bottom + ' [role="tabpanel"]:not([hidden]) button[aria-label^="Kill "]')).then(button => button.click())
    await absent('bottom-1-3')
    await until('trash closes tab', () => !document.querySelector(bottom + ' [aria-label="Close Terminal 2"]'))
    transcript.push({ action: 'trash-close', tabs: Array.from(document.querySelectorAll(bottom + ' [role="tab"]'), node => node.textContent.trim()) })
    await sameProcess('right', rightPid)
    await sameProcess('bottom-1-1', bottomPid)
    stage = 'workspace ownership and restart'
    for (const id of ['right-0', 'right-4-0']) await expectedFailure(api.start(id, size, workspaceId), id)
    await expectedFailure(api.start('right-9001', size, 'missing-workspace'), 'unregistered workspace')
    await expectedFailure(api.start('right', size, other[0].id), 'cross-workspace reattach')
    await api.start('right-4-2', size, workspaceId)
    await cwd('right-4-2')
    await api.stop('right-4-2')
    for (const workspace of other) {
      const off = listen('right-9001')
      await api.start('right-9001', size, workspace.id)
      await cwd('right-9001', workspace.name)
      await expectedFailure(api.start('right-9001', size, workspaceId, root + '/' + workspace.name), 'cross-workspace reattach to the same directory')
      await api.stop('right-9001')
      off()
    }
    await Promise.all([api.start('right-9000', size), api.start('right-9000', size), api.stop('right-9000')])
    await absent('right-9000')
    stage = 'terminal dimensions and environment'
    api.resize('right', { cols: 110, rows: 32 })
    api.write('right', "printf '__HYDRA_SIZE:%s\\n' \"$(stty size)\"; if ! printenv HYDRA_TERMINAL_PARITY_SCOPE DESKTOP_PARITY_TOKEN >/dev/null; then [ -z \"\${HYDRA_TERMINAL_PARITY_SCOPE+x}\${DESKTOP_PARITY_TOKEN+x}\" ] && printf '__HYDRA_%s__\\n' ENV_CLEAN; fi\r")
    await until('resize and environment', () => has('right', '__HYDRA_SIZE:32 110') && has('right', '__HYDRA_ENV_CLEAN__'))
    stage = 'Electron golden transcript'
    require(JSON.stringify(transcript) === JSON.stringify(expected), JSON.stringify(transcript))
    stage = 'switch to a registered workspace'
    const next = other[1]
    listen('bottom-2-1')
    await click('Choose workspace')
    const item = await until(next.name + ' menu item', () => Array.from(document.querySelectorAll('button[role="menuitem"]'))
      .find(button => button.textContent.trim() === next.name))
    await clickWorkspace(item)
    await workspaceWithSession(root + '/' + next.name)
    await cwd('bottom-2-1', next.name)

    stage = 'open a selected folder while its preview is pending'
    const selectedFolder = other[0].name
    const selectedPath = root + '/' + selectedFolder
    await click('Add workspace')
    await enterPath(root)
    await waitForPath()
    const row = await until(selectedFolder + ' directory row', () => buttonText(chooser(), selectedFolder))
    const fetchDirectory = window.fetch
    let previewSignal
    let releasePreview
    const pendingPreview = new Promise(resolve => { releasePreview = resolve })
    window.fetch = async (input, init) => {
      if (previewSignal === undefined && input.pathname === '/api/host.listDirectory'
        && JSON.parse(init.body).payload.path === selectedPath) {
        previewSignal = init.signal
        const response = await fetchDirectory(input, init)
        await pendingPreview
        return response
      }
      return fetchDirectory(input, init)
    }
    try {
      await clickWorkspace(row)
      await until('pending folder preview', () => previewSignal
        && chooser()?.querySelector('button[aria-current="true"]')?.textContent.trim() === selectedFolder)
      await clickWorkspace(await chooserButton('Open'))
      await workspaceWithSession(selectedPath)
      require(previewSignal.aborted, 'Open did not supersede the pending folder preview')
    } finally {
      window.fetch = fetchDirectory
      releasePreview()
    }

    stage = 'directory errors and cancellation'
    const savedProjects = async () => (await rpc('workspace.list', {})).items
      .filter(item => item.kind !== 'task').map(item => item.workspaceId)
    const beforeCancel = await savedProjects()
    await click('Add workspace')
    await enterPath(root)
    await waitForPath()
    ;(await chooserButton('unreadable')).click()
    await until('unreadable folder row error', () => chooser()?.querySelector('[role="alert"]')?.textContent.includes('EACCES'))
    require(!buttonText(chooser(), 'Open'), 'a failed folder selection enabled opening its parent')
    ;(await chooserButton('Cancel')).click()
    await until('unreadable selection chooser closed', () => !chooser())
    await click('Add workspace')
    for (const [name, code] of [['does not exist', 'ENOENT'], ['unreadable', 'EACCES']]) {
      await typePath(root + '/' + name)
      const openInvalid = await chooserButton('Open')
      openInvalid.click()
      await until(name + ' directory error', () => {
        const message = chooser()?.querySelector('[role="alert"]')?.textContent
        return message?.includes(name) && message.includes(code)
      })
      require(!buttonText(chooser(), 'Open'), 'an invalid path could be adopted')
    }
    const cancel = await chooserButton('Cancel')
    cancel.click()
    await until('cancelled chooser closed', () => !chooser())
    require(JSON.stringify(await savedProjects()) === JSON.stringify(beforeCancel), 'cancelling modified the workspace registry')
    require(selectedTitle() === selectedFolder, 'cancelling changed the active workspace')

    stage = 'projectless task folder'
    const oldRoot = await taskRoot()
    const existingTask = await taskWorkspace()
    require(existingTask.path.startsWith(oldRoot + '/'), 'the original task used a different root')
    const settings = await until('open Settings', () => document.querySelector('button[aria-haspopup="dialog"]'))
    settings.click()
    const general = await until('General settings', () => buttonText(lastDialog(), 'General'))
    general.click()
    const chooseFolder = await until('projectless task folder picker', () => buttonText(lastDialog(), 'Choose folder'))
    chooseFolder.click()
    await enterPath(tasks)
    const chooseRoot = await waitForPath()
    chooseRoot.click()
    await until('new task root persisted', async () => !chooser() && await taskRoot() === tasks)
    const closeSettings = await until('close Settings', () => buttonText(lastDialog(), 'Close'))
    closeSettings.click()
    const newTask = await taskWorkspace()
    require(newTask.path.startsWith(tasks + '/'), 'a new task ignored the selected root')
    const workspaces = (await rpc('workspace.list', {})).items
    require(workspaces.find(item => item.workspaceId === existingTask.workspaceId)?.path === existingTask.path,
      'changing the root moved an existing task')

    stage = 'create and open a workspace directory'
    window.dispatchEvent(new Event('hydra:open-workspace-folder'))
    await enterPath(root)
    await waitForPath()
    const newFolderButton = await chooserButton('New folder')
    newFolderButton.click()
    const folderName = await until('new folder name', () => lastDialog()?.querySelector('input[aria-label="Folder name"]'))
    fill(folderName, newFolder)
    const create = await until('create workspace directory', () => buttonText(lastDialog(), 'Create'))
    create.click()
    await until('new folder selected in chooser', () =>
      chooser()?.querySelector('button[aria-current="true"]')?.textContent.trim() === newFolder)
    const openCreated = await chooserButton('Open')
    openCreated.click()
    await workspaceWithSession(root + '/' + newFolder)
    finish()
  } catch (error) {
    const detail = stage === 'workspace UI and panel lifetime'
      ? ' ' + JSON.stringify({
        bottom: document.querySelector(bottom)?.textContent.slice(-250),
        running: await api.list().catch(() => []),
      })
      : ''
    finish(new Error(String(error.message ?? error) + detail))
  }
})
