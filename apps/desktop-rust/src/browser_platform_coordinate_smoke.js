// Run only in the hidden Browser fixture through the production shell bridges.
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
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'coordinate-fixture', method, payload }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result))
    return result.value
  }
  const site = async (path, value) => {
    const response = await fetch(new URL('coordinate/' + path, fixture), value === undefined ? {} : {
      method: 'POST', body: JSON.stringify(value),
    })
    if (!response.ok) throw new Error(path + ' ' + await response.text())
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
    await until('Coordinate Browser panel', () => {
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
      controlEnabled: true, browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' },
    } })
    const personal = (await api.request({ kind: 'new' })).active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('coordinate/personal', fixture).href })
    const prompt = phase => rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'COORDINATE ' + phase }] })
    const finished = phase => until('Coordinate ' + phase, () => document.body.innerText.includes('Coordinate ' + phase + ' complete'))
    const run = async phase => { await prompt(phase); await finished(phase) }
    await run('setup')
    const agent = (await api.request({ kind: 'state' })).tabs.find(tab => tab.agent)
    if (!agent) throw new Error('The Coordinate Agent tab was not created')
    await site('register', { tabId: agent.id, document: agent.document, personal })
    await api.request({ kind: 'select', tab: personal })
    const verify = async phase => {
      const state = await api.request({ kind: 'state' })
      const assigned = state.tabs.find(tab => tab.agent)
      if (state.active !== personal || assigned?.id !== agent.id || state.tabs.filter(tab => tab.agent).length !== 1) {
        throw new Error('Coordinate input changed the assigned tab or personal selection')
      }
      await site('verify', { phase, tabId: assigned.id, personal, document: assigned.document })
      return assigned
    }
    for (const phase of ['visual', 'left', 'double', 'triple', 'middle', 'right', 'outside', 'file', 'label', 'frame']) {
      await run(phase)
      await verify(phase)
    }
    await site('mode', { value: 'replace' })
    await run('replace')
    await verify('replace')
    await site('mode', { value: 'document' })
    await run('document')
    const replacement = await until('Coordinate replacement document', async () => {
      const state = await api.request({ kind: 'state' })
      return state.tabs.find(tab => tab.id === agent.id && tab.document !== agent.document && !tab.loading)
    })
    await verify('document')
    await site('mode', { value: 'hold' })
    await prompt('pending')
    await until('Coordinate native pointer pending', async () => (await site('pending')).held)
    await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
    const paused = await verify('takeover')
    if (!paused.agentPaused) throw new Error('Coordinate takeover did not pause the assigned Agent tab')
    await site('release', { tabId: agent.id })
    await finished('pending')
    await run('paused')
    await verify('paused')
    await api.request({ kind: 'agentPaused', tab: agent.id, paused: false })
    await site('mode', { value: 'normal' })
    await run('returned')
    const returned = await verify('returned')
    if (returned.document !== replacement.document || returned.agentPaused) throw new Error('Coordinate return changed the assigned document')
    await site('finished', { tabId: agent.id, personal })
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
