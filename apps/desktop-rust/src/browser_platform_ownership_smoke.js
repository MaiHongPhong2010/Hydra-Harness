// Run only in the hidden Browser fixture, through the production shell bridges.
(async (fixture, popout) => {
  popout = popout === true
  const marker = 'browser-platform-smoke'
  const role = popout ? 'BETA' : 'ALPHA'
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
      body: JSON.stringify({ type: 'client-request', rpcId: 'ownership', method, payload }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result))
    return result.value
  }
  const site = async (path, value) => {
    const response = await fetch(new URL(path, fixture), value === undefined ? {} : {
      method: 'POST', body: JSON.stringify(value),
    })
    if (!response.ok) throw new Error(path + ' ' + await response.text())
    return response.json()
  }
  const channel = new BroadcastChannel('hydra-hidden-browser-ownership')
  try {
    const owner = new URL(location.href)
    if (!popout && !owner.searchParams.has(marker)) {
      owner.searchParams.set('session', (await rpc('session.create', { projectless: true })).sessionId)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    await until(role + ' Browser panel', () => {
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
    let tabUpdates = 0
    window.addEventListener('hydra:browser-tab-state-changed', () => { tabUpdates++ })
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    const browsingPermission = browsing => rpc('settings.update', { ns: 'browser-electron', patch: {
      controlEnabled: true, browserPermissions: { browsing, downloads: 'block', uploads: 'block' },
    } })
    await browsingPermission('allow')
    const state = () => api.request({ kind: 'state' })
    const created = await api.request({ kind: 'new' })
    const personal = created.active
    await api.request({ kind: 'navigate', tab: personal, url: new URL('ownership/personal-' + role.toLowerCase(), fixture).href })
    const run = async (operation, payload) => {
      switch (operation) {
        case 'ready': return { sessionId, personal }
        case 'state': return state()
        case 'personal': {
          const button = await until(role + ' personal tab button', () =>
            [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
              .find(node => node.title === 'personal-' + role.toLowerCase() + ' ownership fixture'))
          button.click()
          return until(role + ' selected personal tab', async () => (await state()).active === personal)
        }
        case 'prompt': return rpc('session.prompt', { sessionId, mode: 'queue', content: [{
          type: 'text', text: 'OWNERSHIP ' + role + ' ' + payload,
        }] })
        case 'completed': return document.body.innerText.includes('Ownership ' + role + ' ' + payload + ' complete')
        default: throw new Error('Unsupported ownership fixture command')
      }
    }
    if (popout) {
      channel.onmessage = async ({ data }) => {
        if (!data.id || !data.operation) return
        try { channel.postMessage({ id: data.id, result: await run(data.operation, data.payload) }) }
        catch (error) { channel.postMessage({ id: data.id, error: String(error.message ?? error) }) }
      }
      return
    }
    let sequence = 0
    const pending = new Map()
    channel.onmessage = ({ data }) => {
      const reply = pending.get(data.id)
      if (!reply) return
      pending.delete(data.id)
      clearTimeout(reply.timeout)
      if (data.error) reply.reject(new Error(data.error))
      else reply.resolve(data.result)
    }
    const remote = (operation, payload) => new Promise((resolve, reject) => {
      const id = ++sequence
      const timeout = setTimeout(() => { pending.delete(id); reject(new Error('Pop-out ' + operation + ' timed out')) }, 2_000)
      pending.set(id, { resolve, reject, timeout })
      channel.postMessage({ id, operation, payload })
    })
    const beta = (await rpc('session.create', { projectless: true })).sessionId
    await window.hydraOpenSessionWindow(beta)
    const ready = await until('hidden pop-out bridge', () => remote('ready').catch(() => false))
    if (ready.sessionId !== beta || beta === sessionId) throw new Error('Pop-out bound the wrong conversation')
    const finished = (phase, child = false) => until((child ? 'BETA ' : 'ALPHA ') + phase,
      () => child ? remote('completed', phase) : run('completed', phase))
    await Promise.all([run('prompt', 'setup'), remote('prompt', 'setup')])
    await Promise.all([finished('setup'), finished('setup', true)])
    const ownTab = (snapshot, name) => {
      const agents = snapshot.tabs.filter(tab => tab.agent)
      if (agents.length !== 1 || agents[0].url !== new URL('ownership/' + name.toLowerCase(), fixture).href) {
        throw new Error(name + ' source tab was not preserved: ' + JSON.stringify(snapshot))
      }
      return agents[0]
    }
    const initialAlpha = await state()
    const initialBeta = await remote('state')
    const alpha = ownTab(initialAlpha, 'ALPHA')
    const betaTab = ownTab(initialBeta, 'BETA')
    if (initialAlpha.active !== alpha.id || initialBeta.active !== betaTab.id) throw new Error('The first Agent tab was not revealed')
    const identities = { alpha: alpha.id, beta: betaTab.id, alphaDocument: alpha.document,
      betaDocument: betaTab.document, alphaSession: sessionId, betaSession: beta }
    await site('ownership/register', identities)
    await Promise.all([run('personal'), remote('personal')])
    await Promise.all([run('prompt', 'background'), remote('prompt', 'background')])
    await Promise.all([finished('background'), finished('background', true)])
    const selected = await state()
    const selectedBeta = await remote('state')
    if (selected.active !== personal || selectedBeta.active !== ready.personal) {
      throw new Error('Agent work replaced the user-selected personal tab')
    }
    if (ownTab(selected, 'ALPHA').id !== alpha.id || ownTab(selectedBeta, 'BETA').id !== betaTab.id
      || ownTab(selected, 'ALPHA').document !== alpha.document || ownTab(selectedBeta, 'BETA').document !== betaTab.document) {
      throw new Error('Agent work changed its assigned tab')
    }
    const notificationBaseline = tabUpdates
    await run('prompt', 'opened')
    await finished('opened')
    const opened = await state()
    const extra = opened.tabs.find(tab => tab.agent && tab.url === new URL('ownership/alpha-extra', fixture).href)
    if (opened.active !== personal || !extra || extra.id === alpha.id) throw new Error('Opening an Agent target displaced the selected personal tab')
    await until('Agent-open inventory notification', () => tabUpdates > notificationBaseline)
    await site('ownership/register-tabs', { alphaExtra: extra.id })
    await run('prompt', 'spare')
    await finished('spare')
    const withSpare = await state()
    const spare = withSpare.tabs.find(tab => tab.agent && tab.url === new URL('ownership/alpha-spare', fixture).href)
    if (withSpare.active !== personal || !spare || spare.id === extra.id) throw new Error('The second Agent open changed personal selection')
    await site('ownership/register-tabs', { alphaSpare: spare.id })
    const beforeSwitch = tabUpdates
    await run('prompt', 'selected')
    await finished('selected')
    const afterSwitch = await state()
    if (afterSwitch.active !== personal || afterSwitch.tabs.some(tab => tab.id === spare.id)) throw new Error('Agent switch or close took the personal tab')
    await until('Agent-switch inventory notification', () => tabUpdates > beforeSwitch)
    const extraButton = await until('extra Agent tab button', () =>
      [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
        .find(node => node.title === 'Agent · alpha-extra ownership fixture'))
    extraButton.click()
    await until('user-selected Agent surface', async () => (await state()).active === extra.id)
    await run('prompt', 'following')
    await finished('following')
    const followed = await state()
    if (followed.active !== alpha.id || ownTab(followed, 'ALPHA').id !== alpha.id) throw new Error('The visible Agent surface did not follow its logical target')
    if ((await remote('state')).active !== ready.personal) throw new Error('ALPHA tab management displaced the other window')
    await site('ownership/foreground-verified', { initialReveal: true, personalPreserved: true, followedAgent: true, notifications: true })
    await api.request({ kind: 'select', tab: alpha.id })
    await run('prompt', 'pending')
    await until('native page click pending', async () => (await site('ownership/hold-state')).pending)
    const pendingObservation = state()
    await Promise.resolve()
    await api.request({ kind: 'agentPaused', tab: alpha.id, paused: true })
    await pendingObservation
    if (!ownTab(await state(), 'ALPHA').agentPaused) throw new Error('Takeover was not acknowledged')
    await site('ownership/takeover-ack', { tab: alpha.id })
    // The other native HWND must still accept its own Host task before ALPHA's page is released.
    await remote('prompt', 'independent')
    await finished('independent', true)
    if (ownTab(await remote('state'), 'BETA').agentPaused) throw new Error('Takeover revoked the other conversation')
    await site('ownership/release', {})
    await finished('pending')
    await api.request({ kind: 'agentPaused', tab: alpha.id, paused: false })
    await browsingPermission('ask')
    await run('prompt', 'paused')
    const oldApproval = await until('queued Browser typing approval', () =>
      [...document.querySelectorAll('[data-approval-key]')]
        .find(card => card.textContent.includes('Browser permissions: browsing. Action: browser_type.')))
    await api.request({ kind: 'agentPaused', tab: alpha.id, paused: true })
    await until('revoked Browser typing approval', () => !oldApproval.isConnected)
    await api.request({ kind: 'agentPaused', tab: alpha.id, paused: false })
    await finished('paused')
    await browsingPermission('allow')
    await run('prompt', 'resumed')
    await finished('resumed')
    const returnedAlpha = ownTab(await state(), 'ALPHA')
    const returnedBeta = ownTab(await remote('state'), 'BETA')
    if (returnedAlpha.id !== alpha.id || returnedBeta.id !== betaTab.id
      || returnedAlpha.document !== alpha.document || returnedBeta.document !== betaTab.document) {
      throw new Error('Returning control replaced a source tab')
    }
    await site('ownership/verified', identities)
    location.replace('/?' + new URLSearchParams({ [marker]: 'ok' }))
  } catch (error) {
    if (popout) channel.postMessage({ error: String(error.message ?? error) })
    else location.replace('/?' + new URLSearchParams({ [marker]: 'error', detail: String(error.message ?? error) }))
  }
})
