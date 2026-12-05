// The matching hidden fixture uses only production shell and Browser bridges.
(async fixture => {
  const marker = 'browser-platform-smoke'
  const until = async (label, read) => {
    for (let attempt = 0; attempt < 240; attempt++) {
      const value = await read()
      if (value) return value
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, { method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'network-fixture', method, payload }) })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result))
    return result.value
  }
  const site = async (path, value) => {
    const response = await fetch(new URL('network/' + path, fixture), value === undefined ? {} : { method: 'POST', body: JSON.stringify(value) })
    if (!response.ok) throw new Error(path + ' ' + await response.text())
    return response.json()
  }
  try {
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture'); location.replace(owner); return
    }
    await until('Network Browser panel', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : ''
        if (action) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
        return false
      }
      if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' })); return false
    })
    const sessionId = owner.searchParams.get('session'), api = window.hydraBrowser
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    await rpc('settings.update', { ns: 'browser-electron', patch: { controlEnabled: true,
      browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } } })
    const personal = (await api.request({ kind: 'new' })).active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('network/personal', fixture).href })
    const prompt = phase => rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'NETWORK ' + phase }] })
    const finished = phase => until('Network ' + phase, () => document.body.innerText.includes('Network ' + phase + ' complete'))
    const run = async phase => { await prompt(phase); await finished(phase) }
    await run('setup')
    const initial = (await api.request({ kind: 'state' })).tabs.find(tab => tab.agent)
    if (!initial) throw new Error('Network Agent tab missing')
    await until('Personal network receipt', async () => (await site('status')).personal === 1)
    await site('bind', { tabId: initial.id, document: initial.document, personal, sessionId })
    await api.request({ kind: 'select', tab: personal })
    const verify = async phase => {
      const state = await api.request({ kind: 'state' }), current = state.tabs.find(tab => tab.agent)
      if (state.active !== personal || current?.id !== initial.id || state.tabs.filter(tab => tab.agent).length !== 1) {
        throw new Error('Network read changed the assigned tab or selected personal tab')
      }
      await site('verify', { phase, tabId: current.id, document: current.document, personal })
      return current
    }
    for (const phase of ['collect', 'list', 'filtered', 'headers', 'request', 'response', 'bodyrequest', 'bodyresponse', 'navigate', 'stale', 'collectnew', 'listnew']) {
      await run(phase); await verify(phase)
    }
    await api.request({ kind: 'agentPaused', tab: initial.id, paused: true })
    const paused = await api.request({ kind: 'state' })
    if (paused.active !== personal || !paused.tabs.find(tab => tab.id === initial.id)?.agentPaused) throw new Error('Network takeover was not acknowledged')
    await run('paused'); await verify('paused')
    await api.request({ kind: 'agentPaused', tab: initial.id, paused: false })
    for (const phase of ['resumed', 'collectreturned', 'listreturned']) { await run(phase); await verify(phase) }
    const config = await site('status')
    if (config.lifecycle) {
      const intervene = async operation => {
        const phase = 'pending' + operation
        await site('lifecycle', { action: 'arm', operation })
        await prompt(phase)
        await until('Network pending read ' + operation, async () => (await site('status')).readPending)
        if (document.body.innerText.includes('Network ' + phase + ' complete')) throw new Error('Network read completed before revocation')
        if (operation === 'takeover') await api.request({ kind: 'agentPaused', tab: initial.id, paused: true })
        else await site('lifecycle', { action: 'intervene', operation })
        await finished(phase); await verify(phase)
        if (operation !== 'takeover') await until('Network native transport revocation ' + operation, async () => {
          const reports = (await site('status')).transportReports
          return reports.filter(report => report.kind === 'revoked-read').length === (operation === 'cancel' ? 1 : 2)
        })
        await site('lifecycle', { action: 'release', operation })
        if (operation === 'takeover') await api.request({ kind: 'agentPaused', tab: initial.id, paused: false })
      }
      await intervene('cancel')
      await run('aftercancel'); await verify('aftercancel')
      await intervene('takeover')
      for (const phase of ['aftertakeover', 'collectafterhold', 'listafterhold']) { await run(phase); await verify(phase) }
      await intervene('replace')
      for (const phase of ['afterreplace', 'collectafterreplace', 'listafterreplace', 'headersafterreplace']) { await run(phase); await verify(phase) }
    }
    if (config.sessionCancel) {
      await site('lifecycle', { action: 'arm', operation: 'session' })
      await prompt('pendingsession')
      await until('Network session read pending', async () => (await site('status')).readPending)
      const cancelled = await rpc('session.cancel', { sessionId })
      if (cancelled.accepted !== true) throw new Error('Network session cancellation was not accepted')
      await site('session-cancelled', { sessionId, accepted: cancelled.accepted })
      await until('Network user abort persisted before callback release', async () => {
        const state = await site('status')
        return state.readPending && state.sessionProof?.userAbortedTurn
          && state.transportReports.some(report => report.kind === 'session-cancel-refused')
      })
      await verify('pendingsession')
      await site('lifecycle', { action: 'release', operation: 'session' })
      await run('aftersession'); await verify('aftersession')
    }
    await site('finished', { tabId: initial.id, personal })
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
