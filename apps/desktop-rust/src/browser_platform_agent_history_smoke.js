// Exercise Browser history through the actual Windows Host and its native tab.
(async fixture => {
  const marker = 'browser-platform-smoke'
  const until = async (label, read) => {
    for (let count = 0; count < 240; count++) {
      const value = await read()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'history', method, payload }) })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result))
    return result.value
  }
  const site = async (path, body) => {
    const response = await fetch(new URL(path, fixture), body === undefined ? {} : { method: 'POST', body: JSON.stringify(body) })
    if (!response.ok) throw new Error(await response.text())
    return response.json()
  }
  try {
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    await until('Browser panel', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : ''
        if (action) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
        return false
      }
      if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    const config = await site('history/config')
    const sessionId = owner.searchParams.get('session')
    const api = window.hydraBrowser
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    const policy = browsing => rpc('settings.update', { ns: 'browser-electron', patch: {
      controlEnabled: true, browserPermissions: { browsing, uploads: 'block', downloads: 'block' },
    } })
    await policy('allow')
    const created = await api.request({ kind: 'new' })
    const personal = created.active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('personal', fixture).href })
    const run = async (phase, decision) => {
      await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'HISTORY ' + phase }] })
      let answered = false
      await until('history ' + phase, () => {
        const card = [...document.querySelectorAll('[data-approval-key]')]
          .find(card => card.textContent.includes('History destination ' + config.first + '/a'))
        if (decision && card && !answered) {
          const button = [...card.querySelectorAll('button')].find(button => button.textContent.trim() === decision)
          if (button) { answered = true; button.click() }
        }
        return document.body.innerText.includes('History ' + phase + ' complete')
      })
      if (decision && !answered) throw new Error('History destination approval did not appear')
    }
    await run('setup')
    let state = await api.request({ kind: 'state' })
    const agent = state.tabs.find(tab => tab.agent)
    if (!agent || agent.url !== config.second + '/b') throw new Error('History setup did not retain its Agent tab')
    await api.request({ kind: 'select', tab: personal })
    const preserved = async () => {
      state = await api.request({ kind: 'state' })
      if (state.active !== personal || state.tabs.filter(tab => tab.agent).length !== 1
        || !state.tabs.some(tab => tab.id === agent.id && tab.agent)) throw new Error('History changed the personal selection or Agent tab')
    }
    await run('roundtrip')
    await preserved()
    await run('same-document')
    await preserved()
    const unchanged = async () => {
      const actual = (await api.request({ kind: 'state' })).tabs.find(tab => tab.id === agent.id)
      if (actual?.url !== config.second + '/b' || actual.loading) throw new Error('Unapproved history changed the source page')
    }
    await api.siteSettings.save({ origin: config.first, access: 'block', media: 'block', location: 'block', notifications: 'block' })
    const blocked = await site('history/counts')
    await run('blocked')
    await unchanged()
    if (JSON.stringify(await site('history/counts')) !== JSON.stringify(blocked)) throw new Error('Blocked history reached the target page')
    await api.siteSettings.remove(config.first)
    await policy('ask')
    const denied = await site('history/counts')
    await run('denied', 'Reject')
    await unchanged()
    if (JSON.stringify(await site('history/counts')) !== JSON.stringify(denied)) throw new Error('Rejected history reached the target page')
    await run('approved', 'Allow once')
    await policy('allow')
    await preserved()
    await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
    await run('paused')
    await api.request({ kind: 'agentPaused', tab: agent.id, paused: false })
    await preserved()
    await site('history/verified', { tabId: agent.id, personal, url: state.tabs.find(tab => tab.id === agent.id).url })
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
