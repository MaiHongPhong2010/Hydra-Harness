// Run only on the private Inspector desktop through the production shell bridges.
(async (fixture, secret) => {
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
      body: JSON.stringify({ type: 'client-request', rpcId: 'inspector-fixture', method, payload }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' failed in the Inspector fixture')
    return result.value
  }
  try {
    if (typeof secret !== 'string' || !/^[a-f0-9]{64}$/.test(secret)) {
      throw new Error('Missing Inspector fixture authentication')
    }
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(secret),
      { name: 'HMAC', hash: 'SHA-256' }, false, ['sign'])
    let sequence = 0
    const phase = async (name, value) => {
      const payload = JSON.stringify({ sequence: ++sequence, origin: location.origin, phase: name, ...value })
      const bytes = await crypto.subtle.sign('HMAC', key, new TextEncoder().encode(payload))
      const signature = Array.from(new Uint8Array(bytes), byte => byte.toString(16).padStart(2, '0')).join('')
      const response = await fetch(new URL('inspector/phase', fixture), {
        method: 'POST', body: JSON.stringify({ payload, signature }),
      })
      if (!response.ok) throw new Error('Inspector observer rejected phase ' + name)
      return response.json()
    }
    await until('Inspector Browser panel', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label')
          ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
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
    const openPersonal = async path => {
      const id = (await api.request({ kind: 'new' })).active
      const url = new URL('inspector/' + path, fixture).href
      await api.request({ kind: 'navigate', tab: id, url })
      await until('Inspector personal page', async () => {
        const state = await api.request({ kind: 'state' })
        return state.active === id && state.tabs.some(tab => tab.id === id && !tab.agent && !tab.loading && tab.url === url)
      })
      return id
    }
    const first = await openPersonal('personal-one')
    await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'INSPECTOR setup' }] })
    await until('Inspector Agent setup', () => document.body.innerText.includes('Inspector setup complete'))
    const assigned = (await api.request({ kind: 'state' })).tabs.find(tab => tab.agent)
    if (!assigned) throw new Error('Inspector Agent tab was not created')
    await api.request({ kind: 'select', tab: assigned.id })
    const selected = async (tab, agent, paused) => {
      const state = await api.request({ kind: 'state' })
      const current = state.tabs.find(value => value.id === tab)
      if (state.active !== tab || !current || current.agent !== agent || current.agentPaused !== paused) {
        throw new Error('Inspector selection or tab authority changed')
      }
      return { tab, active: state.active, agent, paused }
    }
    const shortcut = async (tab, agent, paused, opened) => {
      await selected(tab, agent, paused)
      const result = await window.__TAURI_INTERNALS__.invoke('native_browser', {
        request: { kind: 'smokeShortcutGuard', capture: false, inspector: true },
      })
      if (result.tab !== tab || result.agent !== agent || result.paused !== paused
        || result.opened !== opened || result.rejected !== !opened || result.physicalInput !== false) {
        throw new Error('Native Inspector shortcut did not follow the selected tab policy')
      }
      return result
    }
    const initial = await phase('initial', await selected(assigned.id, true, false))
    if (!initial.ready || initial.count !== 0) throw new Error('Inspector initial window baseline was not empty')
    const active = await shortcut(assigned.id, true, false, false)
    const rejectedActive = await phase('agent-active', { ...await selected(assigned.id, true, false), native: active })
    if (!rejectedActive.ready || rejectedActive.count !== 0) throw new Error('Agent Inspector shortcut opened a window')
    await api.request({ kind: 'agentPaused', tab: assigned.id, paused: true })
    const paused = await shortcut(assigned.id, true, true, false)
    const rejectedPaused = await phase('agent-paused', { ...await selected(assigned.id, true, true), native: paused })
    if (!rejectedPaused.ready || rejectedPaused.count !== 0) throw new Error('Taken-over Agent Inspector shortcut opened a window')
    await api.request({ kind: 'select', tab: first })
    const opened = await shortcut(first, false, false, true)
    await until('Personal F12 Inspector window', async () => {
      const proof = await phase('personal-f12', { ...await selected(first, false, false), native: opened })
      return proof.ready && proof.count === 1
    })
    const second = await openPersonal('personal-two')
    if (second === first || second === assigned.id) throw new Error('Inspector personal tabs were not distinct')
    await api.request({ kind: 'smokePageMenu', click: false, menu: 'developerTools' })
    await until('Personal context-menu Inspector window', async () => {
      // State reads drain the native menu action before the independent window sample.
      const proof = await phase('personal-menu', { ...await selected(second, false, false), method: 'context-menu' })
      return proof.ready && proof.count === 2
    })
    const final = await api.request({ kind: 'state' })
    if (final.active !== second || !final.tabs.some(tab => tab.id === assigned.id && tab.agent && tab.agentPaused)
      || ![first, second].every(id => final.tabs.some(tab => tab.id === id && !tab.agent))) {
      throw new Error('Inspector actions changed the Browser tab inventory')
    }
    const finished = await phase('finished', { tab: second, active: final.active, agent: false, paused: false,
      agentTab: assigned.id, personalTabs: [first, second] })
    if (!finished.ready || finished.count !== 2) throw new Error('Inspector observer did not confirm both personal windows')
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
