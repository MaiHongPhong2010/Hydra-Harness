(async (root, windows) => {
  let stage = 'native bridge availability'
  const proof = { checks: {}, sourceCwd: root }
  const terminals = new Set()
  const listeners = []
  const require = (condition, message) => { if (!condition) throw new Error(message) }
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 300; attempt++) {
      const value = await probe()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const rpcId = 'native-fork-' + method
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId, method, payload }) })
    const envelope = await response.json()
    require(response.ok && envelope.rpcId === rpcId && envelope.result?.ok, method + ': ' + JSON.stringify(envelope.result))
    return envelope.result.value
  }
  const path = value => {
    const normalized = value.replaceAll('\\', '/').replace(/^Microsoft\.PowerShell\.Core\/FileSystem::/i, '').replace(/^\/\/\?\/UNC\//i, '//').replace(/^\/\/\?\//, '').replace(/^\/([a-z])\//i, '$1:/').replace(/\/$/, '')
    return windows ? normalized.toLowerCase() : normalized
  }
  const visible = node => node instanceof HTMLElement && !node.closest('[hidden]') && node.getClientRects().length > 0
  const buttons = (scope = document) => [...scope.querySelectorAll('button')]
  const name = node => node.getAttribute('aria-label')
    ?? node.getAttribute('aria-labelledby')?.split(/\s+/).map(id => document.getElementById(id)?.textContent ?? '').join(' ')
    ?? node.textContent.trim()
  const button = (label, scope = document) => buttons(scope).find(node => visible(node) && !node.disabled && name(node) === label)
  const click = async (label, scope = document) => (await until(label, () => !dismissSetup() && button(label, scope))).click()
  const fill = (node, value) => {
    const prototype = node instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(node, value)
    node.dispatchEvent(new Event('input', { bubbles: true }))
  }
  const dismissSetup = () => {
    const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
    if (!dialog) return false
    const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
    const label = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : undefined
    if (!label) return false
    button(label, dialog)?.click()
    return true
  }
  const finish = error => {
    const query = new URLSearchParams({ 'fork-smoke': error ? 'error' : 'ok', proof: JSON.stringify(proof) })
    if (error) query.set('detail', stage + ': ' + String(error.message ?? error))
    location.replace('/?' + query)
  }
  const panel = selector => document.querySelector(selector)
  const summary = () => [...document.querySelectorAll('[role="dialog"]')].find(node => name(node) === 'Session summary')
  const selectedSummary = async expected => {
    const text = await until('selected session identity', () => {
      if (dismissSetup()) return false
      const dialog = summary()
      if (!dialog) { button('Session summary')?.click(); return false }
      const local = button('Local', dialog)
      if (!local) return false
      if (local.getAttribute('aria-expanded') !== 'true') { local.click(); return false }
      const value = dialog.textContent
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
      return value.includes(expected) && value
    })
    await until('summary closed', () => !summary())
    return text
  }
  try {
    require(window.__TAURI_INTERNALS__ && window.hydraFiles && window.hydraTerminal, 'native main-window bridges are absent')
    proof.checks.nativeBridgesPresent = true
    const api = window.hydraFiles
    const terminal = window.hydraTerminal
    const url = new URL(location.href)
    if (!url.searchParams.has('fork-smoke')) {
      const { workspace } = await rpc('workspace.create', { path: root })
      const source = await rpc('session.create', { workspaceId: workspace.workspaceId })
      url.searchParams.set('session', source.sessionId)
      url.searchParams.set('fork-smoke', 'fixture')
      location.replace(url)
      return
    }
    stage = 'parent prompt through the native renderer'
    const sourceId = url.searchParams.get('session')
    require(sourceId, 'fixture parent session is missing')
    proof.sourceId = sourceId
    await until('renderer', () => !dismissSetup() && button('Toggle right panel'))
    await until('current composer draft accepted', () => {
      const current = [...document.querySelectorAll('textarea[data-hydra-control="editor"]')].find(node => visible(node) && !node.disabled && !node.readOnly && node.dataset.phase === 'plain')
      if (!current) return false
      current.focus()
      fill(current, 'Reply with the fixture completion. Do not use tools.')
      return [...document.querySelectorAll('[data-input-mirror]')].some(node => node.textContent.includes('Reply with the fixture completion. Do not use tools.')) && button('Send message')
    })
    await click('Send message')
    await until('fixture assistant answer', () => document.body.textContent.includes('NATIVE FORK FIXTURE COMPLETED'))
    await until('parent idle', async () => (await rpc('session.list', {})).items.find(item => item.sessionId === sourceId)?.running === false)
    require((await selectedSummary(sourceId)).includes(root), 'parent selection has the wrong cwd')
    proof.checks.promptCompletedThroughUI = true
    stage = 'fork through the actual conversation action'
    const branch = await until('fork action', () => buttons().filter(node => node.getAttribute('aria-label') === 'Branch into a new conversation' && !node.disabled).at(-1))
    branch.click()
    const child = await until('durable child', async () => (await rpc('session.list', {})).items.find(item => item.parentSessionId === sourceId))
    require(child.sessionId !== sourceId && path(child.cwd) !== path(root), 'fork did not create an independent checkout')
    proof.childId = child.sessionId
    proof.childCwd = child.cwd
    require((await selectedSummary(child.sessionId)).includes(child.cwd), 'selected native client has not adopted the child cwd')
    const workspaces = (await rpc('workspace.list', {})).items
    const sourceWorkspace = workspaces.find(item => path(item.path) === path(root))
    const childWorkspace = workspaces.find(item => path(item.path) === path(child.cwd) && item.sessionIds.includes(child.sessionId))
    require(sourceWorkspace && childWorkspace, 'fork workspaces are not registered independently')
    proof.sourceWorkspaceId = sourceWorkspace.workspaceId
    proof.childWorkspaceId = childWorkspace.workspaceId
    proof.checks.forkSelectedIndependentCheckout = true
    stage = 'native Files root and real child document'
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'p', code: 'KeyP', ctrlKey: true, cancelable: true }))
    await until('Files adopted child root', () => path(panel('[data-files-root]')?.getAttribute('data-files-root') ?? '') === path(child.cwd))
    const childFile = await api.create(child.cwd, 'child-only.txt', 'file', childWorkspace.workspaceId)
    await api.save(childFile.path, 'native child file before UI edit\n', (await api.read(childFile.path, childWorkspace.workspaceId)).version, childWorkspace.workspaceId)
    const sourceFile = await api.create(root, 'parent-only.txt', 'file', sourceWorkspace.workspaceId)
    await api.save(sourceFile.path, 'parent checkout isolation sentinel\n', (await api.read(sourceFile.path, sourceWorkspace.workspaceId)).version, sourceWorkspace.workspaceId)
    await click('Refresh files')
    const fileRow = await until('child file row', () => buttons(panel('[aria-label="Workspace files"]')).find(node => node.textContent.trim() === 'child-only.txt'))
    fileRow.click()
    const editor = await until('native child editor', () => panel('[aria-label="Editor for child-only.txt"]'))
    require(editor.value === 'native child file before UI edit\n', 'Files displayed a document from another checkout')
    fill(editor, 'native child file saved through the Files UI\n')
    await click('Save', panel('[aria-label="File editor"]'))
    await until('child file saved', async () => (await api.read(childFile.path, childWorkspace.workspaceId)).content === 'native child file saved through the Files UI\n')
    require(await api.read(root + '/child-only.txt', sourceWorkspace.workspaceId).then(() => false, () => true), 'child edit leaked into the parent checkout')
    proof.checks.filesChildContentAndSave = true
    stage = 'native Terminal widget and actual child pwd'
    require((await terminal.list()).length === 0, 'fixture unexpectedly owns an existing terminal')
    await click('Toggle bottom terminal')
    const process = await until('real terminal process', async () => (await terminal.list()).find(item => item.pid > 0))
    terminals.add(process.id)
    require(visible(panel('[aria-label="Terminal output"]')), 'native Terminal output widget is not mounted')
    let output = ''
    listeners.push(terminal.onEvent(process.id, event => {
      if (event.type === 'data') output = (output + event.data).slice(-32768)
    }))
    const shell = process.shell.toLowerCase()
    const command = /^(?:pwsh|powershell)(?:\.exe)?$/.test(shell)
      ? "[Console]::WriteLine(('HYDRA_FORK_'+'CWD=') + (Get-Location).Path + '|HYDRA_FORK_END')"
      : shell === 'cmd.exe'
        ? 'echo HYDRA_FORK_C^WD=%CD%^|HYDRA_FORK_END'
        : "printf 'HYDRA_FORK_%s%s|HYDRA_FORK_END\\n' 'CWD=' \"$PWD\""
    terminal.write(process.id, command + '\r')
    const cwd = await until('real terminal pwd', () => {
      const plain = output.replace(/\x1b\][^\x07]*(?:\x07|\x1b\\)/g, '').replace(/\x1b\[[0-?]*[ -/]*[@-~]/g, '').replace(/[\r\n]/g, '')
      return /HYDRA_FORK_CWD=(.*?)\|HYDRA_FORK_END/.exec(plain)?.[1]
    })
    require(path(cwd) === path(child.cwd), 'Terminal cwd differs from selected child checkout: ' + cwd)
    await until('Terminal renders actual child pwd', () => panel('[aria-label="Terminal output"]').textContent.replace(/[\r\n]/g, '').includes(cwd))
    proof.terminal = { id: process.id, pid: process.pid, shell: process.shell, cwd, canonicalCwd: path(cwd) }
    proof.checks.terminalPwdRendered = true
    proof.checks.terminalActualChildPwd = true
    stage = 'actual Review panel child-only uncommitted diff'
    const right = panel('section[aria-label="Right panel"]')
    await click('Review', right)
    const review = await until('native Review panel', () => [...document.querySelectorAll('section[aria-label="Review"]')].find(visible))
    const scope = review.querySelector('select[aria-label="Review scope"]')
    require(scope, 'Review scope selector is absent')
    scope.value = 'uncommitted'
    scope.dispatchEvent(new Event('change', { bubbles: true }))
    await click('Refresh', review)
    await until('child-only Review diff', () => review.textContent.includes('child-only.txt') && review.textContent.includes('native child file saved through the Files UI'))
    require(!review.textContent.includes('parent-only.txt'), 'Review displayed the parent checkout change')
    require([...review.querySelectorAll('[title]')].some(node => path(node.title) === path(child.cwd)), 'Review workspace label is not the child cwd')
    const parentReview = await rpc('review.workspace', { sessionId: sourceId, mode: 'uncommitted' })
    require(parentReview.files.some(file => file.path === 'parent-only.txt') && !parentReview.files.some(file => file.path === 'child-only.txt'), 'parent diff isolation failed')
    proof.checks.reviewChildOnlyDiff = true
    proof.checks.parentCheckoutIsolated = true
    stage = 'terminal cleanup'
    for (const id of terminals) await terminal.stop(id)
    await until('terminal stopped and reaped', async () => (await terminal.list()).length === 0)
    proof.checks.terminalStopped = true
    for (const dispose of listeners) dispose()
    finish()
  } catch (error) {
    proof.failureDOM = {
      url: location.href,
      summary: summary()?.textContent ?? null,
      activeElement: document.activeElement?.outerHTML.slice(0, 1000),
      buttons: buttons().filter(visible).map(node => ({ name: name(node), disabled: node.disabled })),
      controls: [...document.querySelectorAll('textarea')].map(node => ({value:node.value, disabled:node.disabled, readOnly:node.readOnly, phase:node.dataset.phase, connected:node.isConnected, outer:node.outerHTML.slice(0,1500)})),
      mirrors: [...document.querySelectorAll('[data-input-mirror]')].map(node => node.textContent),
      text: document.body.innerText.slice(0, 12000),
    }
    for (const dispose of listeners) dispose()
    try { for (const id of terminals) await window.hydraTerminal.stop(id) }
    catch (cleanup) { proof.cleanupError = String(cleanup) }
    finish(error)
  }
})
