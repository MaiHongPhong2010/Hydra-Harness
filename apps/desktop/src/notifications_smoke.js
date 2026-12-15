(async () => {
  const mark = (outcome, key, value) => {
    location.replace('/?' + new URLSearchParams({ 'notifications-smoke': outcome, [key]: value }))
  }
  const require = (condition, message) => { if (!condition) throw new Error(message) }
  const until = async (label, probe) => {
    for (let attempt = 0; attempt < 300; attempt++) {
      const value = await probe()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload = {}) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'desktop-notifications', method, payload }),
    })
    const { result } = await response.json()
    require(response.ok && result.ok, method + ' failed: ' + result.error?.message)
    return result.value
  }
  const dialog = title => [...document.querySelectorAll('[role="dialog"]')].find(node =>
    (node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent) === title)
  const button = (scope, text) => [...scope?.querySelectorAll('button') ?? []]
    .find(node => !node.disabled && node.textContent.trim() === text)
  try {
    const native = window.hydraNativeSettings
    await until('notification daemon', async () => (await native.status()).notifications)
    const { sessionId } = await rpc('session.create', { projectless: true })
    const { notify } = native.notifications
    const fixture = { sessionId, title: 'Hydra fixture', body: '<project> & result', kind: 'completion', silent: true }
    const denied = await notify({ ...fixture, id: 'fixture-never', completionPolicy: 'never' })
    require(!denied.delivered && denied.reason === 'Completion policy', 'Never completion policy was ignored')
    const completion = { ...fixture, id: 'fixture-completed', completionPolicy: 'always' }
    const receipts = await Promise.all([notify(completion), notify(completion)])
    require(receipts.filter(receipt => receipt.delivered).length === 1, 'a duplicate notification reached the daemon')
    require(receipts.some(receipt => receipt.reason === 'Already delivered'), 'no duplicate delivery result')
    const question = { ...fixture, body: 'Open this chat?', id: 'fixture-question', kind: 'question', silent: false, completionPolicy: 'never' }
    require((await notify(question)).delivered, 'question delivery depends on completion policy')

    await until('Settings dialog', () => {
      const notice = dialog('Internal Testing Notice')
      if (notice) {
        button(notice, 'Continue')?.click()
        return false
      }
      if (dialog('Settings')) return true
      const settings = document.querySelector('button[aria-label="Settings"], button[aria-haspopup="dialog"]')
      if (settings) settings.click()
      else document.querySelector('button[aria-label="Open sidebar"]')?.click()
      return false
    })
    const general = await until('General settings', () => button(dialog('Settings'), 'General'))
    general.click()
    const policy = await until('completion policy control', () => {
      const control = [...dialog('Settings').querySelectorAll('label')].find(label => label.textContent === 'Turn completion notifications')?.control
      return control instanceof HTMLSelectElement && !control.disabled && control
    })
    policy.value = 'always'
    policy.dispatchEvent(new Event('change', { bubbles: true }))
    await until('accepted completion policy', async () => (await rpc('settings.describe')).namespaces
      .find(item => item.ns === 'notifications')?.value.completion === 'always')
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    await rpc('session.prompt', {
      sessionId, mode: 'queue', content: [{ type: 'text', text: 'Finish the desktop notification fixture.' }],
    })
    await until('fixture model reply in chat history', async () =>
      JSON.stringify(await rpc('session.history', { sessionId })).includes('The notification fixture is complete.'))
    mark('activate', 'session', sessionId)
  } catch (error) {
    mark('error', 'detail', String(error.message ?? error))
  }
})()
