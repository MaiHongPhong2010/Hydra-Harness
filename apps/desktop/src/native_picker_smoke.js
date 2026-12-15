(async root => {
  const mark = (outcome, detail = '') =>
    location.replace('/?' + new URLSearchParams({ 'picker-smoke': outcome, detail }))
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 250; attempt++) {
      const value = await probe()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const projects = async () => {
    const method = 'workspace.list'
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'desktop-picker', method, payload: {} }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error('workspace list failed')
    return result.value.items.filter(item => item.kind !== 'task')
  }
  const active = () => document.querySelector('button[aria-label="Choose workspace"]')?.textContent.trim()
  const add = () => document.querySelector('button[aria-label="Add workspace"]')
  const stage = name => { document.title = 'hydra picker smoke: ' + name }
  try {
    await until('workspace controls', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"]')].at(-1)
      const label = dialog?.getAttribute('aria-label') ?? document.getElementById(dialog?.getAttribute('aria-labelledby'))?.textContent
      if (label === 'Internal Testing Notice' || label === 'Settings') {
        const action = label === 'Internal Testing Notice' ? 'Continue' : 'Close'
        ;[...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
        return false
      }
      return add()
    })
    const before = await projects()
    add().click()
    stage('cancel')
    // KDialog has no renderer DOM; the driver cancels the actual dialog.
    await new Promise(resolve => setTimeout(resolve, 1000))
    if ((await projects()).length !== before.length) throw new Error('cancellation registered a workspace')
    add().click()
    stage('select')
    const project = await until('confirmed KDialog workspace and session', async () => {
      const item = (await projects()).find(item => item.path === root)
      return item && item.sessionIds.length > 0 && active() === item.title && item
    })
    const after = await projects()
    if (after.length !== before.length + 1 || after.filter(item => item.path === project.path).length !== 1) {
      throw new Error('confirmation did not add exactly one workspace')
    }
    mark('ok')
  } catch (error) {
    mark('error', String(error.message ?? error))
  }
})
