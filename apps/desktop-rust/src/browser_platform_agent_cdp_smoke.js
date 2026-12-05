// Drive the real Settings control and per-read approval cards in hidden WebView2.
(async fixture => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') =>
    location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, read) => {
    for (let attempt = 0; attempt < 500; attempt++) {
      const value = await read()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: marker, method, payload }) })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result.error))
    return result.value
  }
  const report = async (path, body) => {
    const response = await fetch(new URL(path, fixture), { method: 'POST', body: JSON.stringify(body) })
    if (!response.ok) throw new Error(await response.text())
  }
  const label = node => node.getAttribute('aria-label') ?? document.getElementById(node.getAttribute('aria-labelledby'))?.textContent
  const dialog = name => [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].find(node => label(node) === name)
  const button = (scope, text) => [...scope.querySelectorAll('button:not(:disabled)')].find(node => node.textContent.trim() === text)
  try {
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    await until('Browser pane', () => {
      for (const [title, action] of [['Internal Testing Notice', 'Continue'], ['Settings', 'Close']]) {
        const popup = dialog(title)
        if (popup) { button(popup, action)?.click(); return false }
      }
      if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    const api = window.hydraBrowser
    if (api?.agentCdpDiagnostics !== true) throw new Error('Windows CDP diagnostics capability is missing')
    const sessionId = owner.searchParams.get('session')
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    await rpc('settings.update', { ns: 'browser-electron', patch: {
      controlEnabled: true, browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' },
    } })
    const personal = (await api.request({ kind: 'new' })).active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('personal', fixture).href })
    const address = revision => new URL('cdp/page-' + revision, fixture).href
    const setDiagnostics = async enabled => {
      window.dispatchEvent(new Event('hydra:open-settings'))
      const settings = await until('Settings', () => dialog('Settings'))
      ;(await until('Browser settings', () => button(settings, 'Browser'))).click()
      const toggle = () => [...settings.querySelectorAll('[role="switch"]')].find(node => label(node) === 'Allow agent CDP diagnostics')
      const control = await until('CDP diagnostics switch', toggle)
      if (control.getAttribute('aria-checked') !== String(!enabled)) throw new Error('Unexpected saved CDP diagnostics switch state')
      control.click()
      await until('acknowledged CDP diagnostics', async () => {
        const { namespaces } = await rpc('settings.describe', {})
        return namespaces.find(item => item.ns === 'browser-electron')?.value?.nativeCdpDiagnostics === enabled
          && toggle()?.getAttribute('aria-checked') === String(enabled)
      })
      ;(await until('close Settings', () => button(settings, 'Close'))).click()
    }
    const run = async (phase, options) => {
      await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'CDP ' + phase }] })
      if (options) {
        const approval = await until('approval for ' + phase, () => [...document.querySelectorAll('[data-approval-key]')]
          .find(card => card.textContent.includes(options.label)
            && card.textContent.includes(new URL(fixture).origin)
            && card.textContent.includes('[' + options.tab + ']')))
        if (options.revoke) await options.revoke(approval)
        else {
          if (options.before) await options.before()
          ;(await until(options.choice, () => button(approval, options.choice))).click()
        }
      }
      await until('CDP ' + phase, () => document.body.innerText.includes('CDP ' + phase + ' complete'))
    }
    await run('setup')
    const agent = (await api.request({ kind: 'state' })).tabs.find(tab => tab.agent)
    if (!agent || agent.id === personal || agent.url !== address(1)) throw new Error('CDP setup did not create the owned page')
    await api.request({ kind: 'select', tab: personal })
    await setDiagnostics(true)
    const layout = { label: 'Run CDP Page.getLayoutMetrics', choice: 'Allow once', tab: agent.id }
    const events = { ...layout, label: 'Read CDP events' }
    const takeover = async approval => {
      await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
      await until('revoked CDP approval', () => !approval.isConnected)
      await api.request({ kind: 'agentPaused', tab: agent.id, paused: false })
    }
    const navigateDuringApproval = async revision => {
      const previous = (await api.request({ kind: 'state' })).tabs.find(tab => tab.id === agent.id)
      await report('cdp/advance', { revision })
      await until('new document during approval', async () => (await api.request({ kind: 'state' })).tabs
        .some(tab => tab.id === agent.id && tab.url === address(revision) && tab.document !== previous.document && !tab.loading))
    }
    await run('layout', layout)
    await run('performance', { ...layout, label: 'Run CDP Performance.getMetrics' })
    await run('reject', { ...layout, choice: 'Reject' })
    await run('events', events)
    await run('eventpage', events)
    await run('eventempty', events)
    await run('eventreject', { ...events, choice: 'Reject' })
    await run('eventtakeover', { ...events, revoke: takeover })
    await run('takeover', { ...layout, revoke: takeover })
    await run('changed', { ...layout, before: () => navigateDuringApproval(2) })
    await run('refresh', layout)
    await run('eventchanged', { ...events, before: () => navigateDuringApproval(3) })
    await run('eventcurrent', events)
    await setDiagnostics(false)
    await run('disabled')
    const after = await api.request({ kind: 'state' })
    if (after.active !== personal || after.tabs.filter(tab => tab.agent).length !== 1
      || !after.tabs.some(tab => tab.agent && tab.id === agent.id && tab.url === address(3))) {
      throw new Error('CDP diagnostics changed the owned tab or personal selection')
    }
    const history = await rpc('session.history', { sessionId, maxMessages: 100 })
    const loggedLifecycle = history.events.filter(entry => entry.event.type === 'tool/result')
      .flatMap(entry => entry.event.data.message.content.flatMap(result => result.content))
      .filter(block => block.type === 'text' && /^\[\d+\] Page\.lifecycleEvent/u.test(block.text))
      .map(block => block.text)
    if (loggedLifecycle.length !== 3) throw new Error('CDP lifecycle evidence was missing from the session log')
    await report('cdp/verified', { agent: agent.id, personal, loggedLifecycle })
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
