// Exercise assigned Agent scrolling while the user keeps a separate personal tab selected.
(async fixture => {
  const marker = 'browser-platform-smoke'
  const until = async (label, read) => {
    for (let attempt = 0; attempt < 1200; attempt++) {
      const value = await read()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'scroll', method, payload }) })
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
    const sessionId = owner.searchParams.get('session')
    const api = window.hydraBrowser
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    await rpc('settings.update', { ns: 'browser-electron', patch: {
      controlEnabled: true, browserPermissions: { browsing: 'allow', downloads: 'block', uploads: 'block' },
    } })
    const created = await api.request({ kind: 'new' })
    const personal = created.active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('personal', fixture).href })
    const approvalKeys = new Set()
    const run = async phase => {
      await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'SCROLL ' + phase }] })
      await until('scroll ' + phase, async () => {
        const approval = [...document.querySelectorAll('[data-approval-key]')]
          .find(node => /(?:Use the iframe form|Search visible text in the iframe|Click the observed target in the iframe|Hover over the observed target in the iframe) at /u.test(node.innerText))
        const key = approval?.getAttribute('data-approval-key')
        if (key && !approvalKeys.has(key)) {
          approvalKeys.add(key)
          const { action } = await site('scroll/frame-approval', { phase, text: approval.innerText })
          const button = [...approval.querySelectorAll('button')].find(candidate => candidate.textContent.trim() === action)
          if (!button) throw new Error('Iframe approval lacked the expected decision')
          button.click()
        }
        return document.body.innerText.includes('Scroll ' + phase + ' complete')
      })
    }
    await run('setup')
    const initial = await api.request({ kind: 'state' })
    const agent = initial.tabs.find(tab => tab.agent)
    if (!agent) throw new Error('Scroll fixture Agent tab was not created')
    await api.request({ kind: 'select', tab: personal })
    const verify = async phase => {
      const state = await api.request({ kind: 'state' })
      const own = state.tabs.filter(tab => tab.agent)
      if (state.active !== personal || own.length !== 1 || own[0].id !== agent.id) throw new Error('Scrolling changed tab ownership or personal selection')
      await site('scroll/verify', { phase, tabId: agent.id, personal, document: own[0].document })
    }
    await verify('setup')
    for (const phase of ['fallback', 'scoped', 'focused', 'edges', 'page', 'page-edge', 'rtl', 'stale']) {
      await run(phase)
      await verify(phase)
    }
    const before = (await api.request({ kind: 'state' })).tabs.find(tab => tab.id === agent.id).document
    await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
    await run('paused')
    await api.request({ kind: 'agentPaused', tab: agent.id, paused: false })
    const returned = (await api.request({ kind: 'state' })).tabs.find(tab => tab.id === agent.id)
    if (returned.document !== before || returned.agentPaused) throw new Error('Returning control changed the scroll document')
    await verify('paused')
    await site('scroll/finished', { tabId: agent.id, personal })
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
