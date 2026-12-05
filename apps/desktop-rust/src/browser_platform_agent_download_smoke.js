(async fixture => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') => location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, check, timeout = 12_000) => {
    for (let attempt = 0; attempt < timeout / 50; attempt++) {
      const result = await check()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: marker, method, payload }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result.error))
    return result.value
  }
  const command = async (path, body) => {
    const response = await fetch(new URL('fixture/' + path, fixture), {
      method: body ? 'POST' : 'GET', headers: { 'content-type': 'application/json' },
      ...(body ? { body: JSON.stringify(body) } : {}),
    })
    if (!response.ok) throw new Error('Fixture ' + path + ' failed')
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
        if (title === 'Internal Testing Notice') [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === 'Continue')?.click()
        return false
      }
      if (document.querySelector('input[aria-label="Browser address"]')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    const api = window.hydraBrowser
    const state = () => api.request({ kind: 'state' })
    const receipts = () => api.downloadManagement.downloads()
    const sessionId = owner.searchParams.get('session')
    await api.bindSession(sessionId)
    await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
    const { directory, scenarios } = await command('config')
    const settings = patch => rpc('settings.update', { ns: 'browser-electron', patch })
    const cancel = async scenario => {
      await until('post-click model request held', async () => {
        const current = await command('diagnostics')
        return current.scenario === scenario.name && current.step === 4 && current.modelHeld && !current.modelClosed
      })
      await command('cancel-ready', { name: scenario.name })
      const result = await rpc('session.cancel', { sessionId })
      if (result.accepted !== true) throw new Error('Session cancellation was not accepted')
    }
    const approvals = () => [...document.querySelectorAll('[data-approval-key]')]
      .filter(card => card.textContent.includes('Browser permissions: downloads.'))
    for (const scenario of scenarios) {
      await settings({ controlEnabled: true, downloadDirectory: directory, askWhereToSave: false,
        browserPermissions: { browsing: 'allow', uploads: 'block', downloads: scenario.policy } })
      const before = await receipts()
      await command('begin', { name: scenario.name })
      await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: 'Download fixture ' + scenario.name }] })
      await until('Agent fixture tab', async () => (await state()).tabs.some(page =>
        page.agent && page.url === new URL('agent-download-page?case=' + scenario.name, fixture).href && !page.loading))
      const agent = (await state()).tabs.find(page => page.agent && page.url.includes('case=' + scenario.name))
      if (scenario.policy === 'ask') {
        const card = await until('owning-chat Downloads question', () => approvals().at(-1)).catch(async error => {
          const diagnostics = await command('diagnostics')
          const native = await Promise.race([state(), new Promise(resolve =>
            setTimeout(() => resolve({ fixtureStateTimeout: true }), 1500))])
          throw new Error(error.message + ': ' + JSON.stringify({ diagnostics,
            nativeStateTimedOut: native.fixtureStateTimeout === true,
            downloadStatus: native.downloadStatus, agent: native.tabs?.find(page => page.id === agent.id) }))
        })
        if (!card.textContent.includes('agent-report.txt')) throw new Error('Downloads approval omitted its file')
        if (scenario.name === 'background') {
          const personal = await api.request({ kind: 'new' })
          await api.request({ kind: 'navigate', tab: personal.active, url: new URL('personal', fixture).href })
          if ((await state()).active === agent.id) throw new Error('The personal tab did not become active')
        }
        if (scenario.name === 'replace-document') await command('replace', { name: scenario.name })
        else if (scenario.name === 'takeover-approval') await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
        else if (scenario.name === 'revoke-approval') await settings({ controlEnabled: false })
        else if (scenario.name === 'cancel-approval') await cancel(scenario)
        else {
          const answer = scenario.name === 'deny' ? 'Reject' : 'Allow once'
          const button = [...card.querySelectorAll('button')].find(button => button.textContent.trim() === answer)
          if (!button) throw new Error('The Downloads answer is missing')
          button.click()
        }
        await until('Downloads question withdrawn', () => !approvals().some(node => node.getAttribute('data-approval-key') === card.getAttribute('data-approval-key')))
      }
      if (scenario.slow) {
        await until('Agent transfer has staged bytes', async () => (await command('state')).staged)
        if (scenario.name === 'takeover-transfer') await api.request({ kind: 'agentPaused', tab: agent.id, paused: true })
        else if (scenario.name === 'revoke-transfer') await settings({ controlEnabled: false })
        else if (scenario.name === 'block-transfer') await settings({ browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } })
        else if (scenario.name === 'cancel-transfer') await cancel(scenario)
        await command('release', { name: scenario.name })
      }
      if (scenario.policy !== 'block') await until('settled Agent download receipt', async () => (await receipts()).some(row =>
        !before.some(old => old.id === row.id) && row.state === (scenario.success ? 'completed' : 'cancelled')))
      await command('complete', { name: scenario.name })
      if (!scenario.cancelled) await until('model turn completed', () => document.body.innerText.includes('Download fixture finished ' + scenario.name))
      if (approvals().length) throw new Error('A settled Agent download retained its question')
      if (scenario.name === 'background' && (await state()).active === agent.id) throw new Error('The Agent selected its background tab')
      if ((await state()).tabs.some(page => page.id === agent.id && page.agentPaused)) {
        await api.request({ kind: 'agentPaused', tab: agent.id, paused: false })
      }
      await settings({ controlEnabled: true })
      if ((await state()).tabs.some(page => page.id === agent.id)) {
        await api.request({ kind: 'close', tab: agent.id })
      }
    }
    await command('verify', {})
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
