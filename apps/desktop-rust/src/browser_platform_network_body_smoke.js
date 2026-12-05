// Hidden synthetic body reads use production tools, one-use approvals and native tab ownership.
(async fixture => {
  const marker = 'browser-platform-smoke'
  const until = async (label, read) => {
    for (let attempt = 0; attempt < 400; attempt++) {
      const value = await read()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'body-fixture', method, payload }) })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result))
    return result.value
  }
  const site = async (path, body) => {
    const response = await fetch(new URL('body/' + path, fixture), { method: 'POST', body: JSON.stringify(body ?? {}) })
    if (!response.ok) throw new Error(await response.text())
    return response.json()
  }
  const button = (scope, text) => [...scope.querySelectorAll('button:not(:disabled)')].find(node => node.textContent.trim() === text)
  try {
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture'); location.replace(owner); return
    }
    await until('Body Browser panel', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : ''
        if (action) button(dialog, action)?.click()
        return false
      }
      if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' })); return false
    })
    const sessionId = owner.searchParams.get('session'), api = window.hydraBrowser
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    const settings = browsing => rpc('settings.update', { ns: 'browser-electron', patch: {
      controlEnabled: true, browserPermissions: { browsing, uploads: 'block', downloads: 'block' } } })
    await settings('allow')
    const personal = (await api.request({ kind: 'new' })).active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('body/personal', fixture).href })
    let tab
    const run = async (phase, approval) => {
      await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'BODY ' + phase }] })
      if (approval) {
        const card = await until('Body approval ' + phase, () => [...document.querySelectorAll('[data-approval-key]')].find(node =>
          node.textContent.includes('Read ' + (phase === 'request' ? 'request' : 'response') + '-body')
          && node.textContent.includes(new URL(fixture).origin) && node.textContent.includes('[' + tab + ']')))
        if (approval.revoke) await approval.revoke(card)
        else {
          await approval.before?.()
          ;(await until('Body approval choice', () => button(card, approval.reject ? 'Reject' : 'Allow once'))).click()
        }
        if (approval.after) await approval.after()
        await site('approval', { phase, tab, rejected: approval.reject === true })
      }
      await until('BODY ' + phase, () => document.body.innerText.includes('Body ' + phase + ' complete'))
      const state = await api.request({ kind: 'state' })
      const current = state.tabs.find(item => item.agent)
      if (tab === undefined) { tab = current?.id; if (!Number.isSafeInteger(tab)) throw new Error('Body Agent tab missing') }
      if (state.active !== personal && phase !== 'setup') throw new Error('Body read changed the personal selection')
      if (current?.id !== tab || state.tabs.filter(item => item.agent).length !== 1) throw new Error('Body read changed assigned tab')
    }
    const takeover = async card => {
      await api.request({ kind: 'agentPaused', tab, paused: true })
      await until('revoked Body approval', () => !card.isConnected)
      await api.request({ kind: 'agentPaused', tab, paused: false })
    }
    await run('setup')
    await api.request({ kind: 'select', tab: personal })
    await site('bind', { tab, personal })
    await run('collect')
    const { responseOnly } = await site('config')
    for (const phase of ['response', ...responseOnly ? [] : ['request'], 'binary', 'oversize']) await run(phase, {})
    await run('reject', { reject: true })
    await run('policy', { before: async () => { await settings('block'); await settings('allow') } })
    await run('refresh')
    await run('takeover', { revoke: takeover })
    await run('refreshagain')
    await site('arm')
    await run('delivery', { after: async () => {
      await until('Body final receipt delivery barrier', async () => (await site('status')).readPending)
      await api.request({ kind: 'agentPaused', tab, paused: true })
      const paused = (await api.request({ kind: 'state' })).tabs.find(item => item.id === tab)
      if (!paused?.agentPaused) throw new Error('Body delivery takeover was not acknowledged')
      await site('takeover', { tab })
    } })
    await site('release')
    await api.request({ kind: 'agentPaused', tab, paused: false })
    await run('refreshdelivery')
    await run('changed', { before: async () => {
      const previous = (await api.request({ kind: 'state' })).tabs.find(item => item.id === tab).document
      await site('advance')
      await until('Body changed document', async () => (await api.request({ kind: 'state' })).tabs
        .some(item => item.id === tab && item.document !== previous && !item.loading))
    } })
    await run('stale')
    await site('verified', { tab, personal })
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
