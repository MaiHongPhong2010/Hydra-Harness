(async (root, separator, reopening) => {
  const marker = 'terminal-smoke'
  const created = 'Workspace created in Hydra'
  const savedInstructions = 'Desktop global instructions.\n'
  let stage = 'load workspace controls'
  const child = name => root + separator + name
  const finish = (result, detail = '') => location.replace('/?' + new URLSearchParams({ [marker]: result, detail }))
  const rpc = async (method, payload = {}) => {
    const rpcId = 'desktop-workspace-smoke'
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId, method, payload }),
    })
    const reply = await response.json()
    if (!response.ok || reply.rpcId !== rpcId || !reply.result?.ok) throw new Error(method + ' failed')
    return reply.result.value
  }
  const until = async (label, poll) => {
    for (let attempt = 0; attempt < 180; attempt++) {
      const result = await poll()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const chooser = () => document.querySelector('[role="dialog"][aria-label="Select Workspace Directory"]')
  const control = (scope, text) => [...(scope?.querySelectorAll('button:not(:disabled)') ?? [])]
    .find(button => button.textContent.trim() === text)
  const byLabel = label => document.querySelector('button[aria-label="' + label + '"]:not(:disabled)')
  const dialogs = () => [...document.querySelectorAll('[role="dialog"]')]
  const dialogTitle = dialog => dialog?.getAttribute('aria-label')
    ?? document.getElementById(dialog?.getAttribute('aria-labelledby'))?.textContent
  const dismissSetup = () => {
    const dialog = dialogs().at(-1)
    const name = dialogTitle(dialog)
    if (name === 'Internal Testing Notice' || name === 'Settings') {
      control(dialog, name === 'Settings' ? 'Close' : 'Continue')?.click()
      return true
    }
    return false
  }
  const workspaceButton = label => until(label, () => !dismissSetup() && byLabel(label))
  const projects = async () => (await rpc('workspace.list')).items.filter(workspace => workspace.kind !== 'task')
  const selected = async path => {
    await until('directory chooser closed after selection', () => {
      if (chooser()?.querySelector('[role="alert"]')) throw new Error('directory chooser rejected the workspace')
      return !chooser()
    })
    return until('selected workspace and session', async () => {
      const workspace = (await projects()).find(entry => entry.path === path)
      const title = byLabel('Choose workspace')?.textContent.trim()
      return workspace?.title === title && workspace?.sessionIds.length > 0 && workspace
    })
  }
  const fill = (input, value) => {
    const prototype = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
    Object.getOwnPropertyDescriptor(prototype, 'value').set.call(input, value)
    input.dispatchEvent(new Event('input', { bubbles: true }))
  }
  const editPath = async path => {
    const field = await until('path editor', () => {
      if (dismissSetup()) return null
      const input = chooser()?.querySelector('input[aria-label="Edit path"]')
      if (input) return input
      // The first directory listing can replace the editor as the picker mounts.
      if (control(chooser(), 'Open')) chooser()?.querySelector('button[aria-label="Edit path"]:not(:disabled)')?.click()
      return null
    })
    fill(field, path)
    await new Promise(resolve => requestAnimationFrame(resolve))
    if (!field.isConnected || field.value !== path) throw new Error('path editor did not retain the typed path')
    return field
  }
  const open = () => until('Open directory', () => control(chooser(), 'Open'))
  const checkGlobalSettings = async save => {
    const settings = () => dialogs().find(dialog => dialogTitle(dialog) === 'Settings')
    const click = async label => (await until(label, () => control(settings(), label))).click()
    ;(await until('Settings button', () => !dismissSetup() && (byLabel('Settings') ?? control(document, 'Settings')))).click()
    await click('Personalization')
    if (settings().querySelector('[aria-label="Settings for"]')) throw new Error('Settings exposes a workspace target')
    const summary = await until('Custom instructions', () => [...settings().querySelectorAll('summary')]
      .find(node => node.textContent.trim() === 'Custom instructions'))
    if (!summary.closest('details')?.open) summary.click()
    const expected = save ? 'Original global instructions.\n' : savedInstructions
    const input = await until('saved global instructions in the editor', () => {
      const editor = settings().querySelector('textarea[aria-label="Custom instructions"]')
      return editor && !editor.disabled && editor.value === expected && editor
    })
    if (save) {
      fill(input, savedInstructions)
      await click('Save')
      await until('global instructions persisted', async () => (await rpc('settings.readInstructions')).content === savedInstructions)
    }
    await click('Models')
    const modelGroups = () => ['Account-backed models', 'API keys']
      .every(label => settings()?.querySelector('section[aria-label="' + label + '"]'))
    await until('global account and API key settings', modelGroups)
    await click('Manage accounts')
    await until('global account inventory', () => {
      const accounts = settings()?.querySelector('section[aria-label="Connected accounts"]')
      const provider = accounts?.querySelector('select[aria-label="Provider"]')
      return provider && !provider.disabled && provider.options.length > 0 && provider.value !== ''
        && [...accounts.querySelectorAll('p')].some(node => node.textContent.trim() === 'No accounts connected.')
    })
    if (settings().querySelector('[aria-label="Settings for"]')) throw new Error('Accounts exposes a workspace target')
    await click('Manage models')
    await until('returned global model settings', modelGroups)
    await click('Close')
    await until('closed Settings', () => !settings())
  }
  try {
    if (reopening) {
      stage = 'reopen saved workspace'
      await workspaceButton('Choose workspace')
      if ((await selected(child(created))).sessionIds.length !== 1) throw new Error('restart replaced the saved session')
      stage = 'read global Settings after restart'
      await checkGlobalSettings(false)
      finish('ok')
      return
    }
    if (!new URL(location.href).searchParams.has(marker)) {
      await rpc('workspace.create', { path: child('workspace B') })
      finish('fixture')
      return
    }
    await workspaceButton('Toggle bottom terminal')
    stage = 'open a typed path'
    ;(await workspaceButton('Add workspace')).click()
    await editPath(root)
    ;(await open()).click()
    await selected(root)
    stage = 'save global Settings with the first workspace selected'
    await checkGlobalSettings(true)
    stage = 'switch to a registered workspace'
    ;(await workspaceButton('Choose workspace')).click()
    ;(await until('previously saved workspace', () => [...document.querySelectorAll('button[role="menuitem"]')]
      .find(item => item.textContent.trim() === 'workspace B'))).click()
    await selected(child('workspace B'))
    stage = 'read the same global Settings from the second workspace'
    await checkGlobalSettings(false)
    stage = 'reject an invalid folder and cancel'
    ;(await workspaceButton('Add workspace')).click()
    await editPath(child('Missing workspace'))
    ;(await open()).click()
    await until('missing directory error', () => chooser()?.querySelector('[role="alert"]')?.textContent.includes('Missing workspace'))
    ;(await until('Cancel', () => control(chooser(), 'Cancel'))).click()
    await until('closed directory chooser', () => !chooser())
    if ((await projects()).length !== 2) throw new Error('cancelling changed the registered workspaces')
    await selected(child('workspace B'))

    stage = 'create a directory through Open Folder'
    window.dispatchEvent(new Event('hydra:open-workspace-folder'))
    const parent = await editPath(root)
    parent.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    await until('list the parent directory', () => !chooser()?.querySelector('input[aria-label="Edit path"]') && control(chooser(), 'Open'))
    ;(await until('New folder', () => control(chooser(), 'New folder'))).click()
    const dialog = () => dialogs().at(-1)
    const input = await until('folder name', () => dialog()?.querySelector('input[aria-label="Folder name"]'))
    fill(input, created)
    ;(await until('Create', () => control(dialog(), 'Create'))).click()
    await until('newly created directory', () => chooser()?.querySelector('button[aria-current="true"]')?.textContent.trim() === created)
    ;(await open()).click()
    await selected(child(created))
    if ((await projects()).length !== 3) throw new Error('expected exactly three distinct workspaces')
    finish('ok')
  } catch (error) {
    finish('error', stage + ': ' + String(error.message ?? error))
  }
})
