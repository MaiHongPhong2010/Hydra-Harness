// Verify the native CEF tools and takeover through the ordinary Browser controls.
(async (fixture, _phase, _native, _hidden, workspace) => {
  const marker = 'browser-platform-smoke'
  const finish = (status, detail = '') => location.replace('/?' + new URLSearchParams({ [marker]: status, detail }))
  const until = async (label, read) => {
    for (let attempt = 0; attempt < 400; attempt++) {
      const result = await read()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw Error(label + ' did not become ready')
  }
  let serial = 0
  const rpc = async (method, payload) => {
    const reply = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: 'cef-smoke-' + (++serial), method, payload }),
    })
    const { result } = await reply.json()
    if (!reply.ok || !result.ok) throw Error(method + ' ' + JSON.stringify(result.error))
    return result.value
  }
  try {
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      const project = workspace ? (await rpc('workspace.create', { path: workspace })).workspace : null
      const { sessionId } = await rpc('session.create', project ? { workspaceId: project.workspaceId } : { projectless: true })
      owner.searchParams.set('session', sessionId)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    const api = await until('native Browser API', () => window.hydraBrowser)
    const sessionId = owner.searchParams.get('session')
    await until('Browser pane', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const label = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = label === 'Internal Testing Notice' ? 'Continue' : label === 'Settings' ? 'Close' : ''
        if (action) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action || button.getAttribute('aria-label') === action)?.click()
        return false
      }
      if (document.querySelector('input[aria-label="Browser address"]:not(:disabled)')) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    await api.bindSession(sessionId)
    const state = () => api.request({ kind: 'state' })
    const prompt = text => rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text }] })
    const completed = text => until(text, () => {
      const approval = [...document.querySelectorAll('[data-approval-key] button')]
        .find(button => button.textContent.trim() === 'Allow once')
      if (approval) throw Error('Auto-Pilot prompted for a CEF Browser action')
      return document.body.innerText.includes(text)
    })
    await prompt('Test the native CEF tools.')
    await completed('Hydra CEF P0 finished')
    await until('Agent CEF tab', async () => (await state()).tabs.some(tab => tab.agent && tab.title === 'Hydra CEF fixture'))
    const button = text => [...document.querySelectorAll('button')].find(button => button.textContent.trim() === text && !button.disabled)
    ;(await until('Take over', () => button('Take over'))).click()
    await until('CEF tab paused', async () => (await state()).tabs.some(tab => tab.agent && tab.agentPaused))
    await prompt('Test CEF while paused.')
    await completed('Hydra CEF paused')
    ;(await until('Return control', () => button('Return control'))).click()
    await until('CEF tab returned', async () => (await state()).tabs.some(tab => tab.agent && !tab.agentPaused))
    await prompt('Test CEF after returning control.')
    await completed('Hydra CEF resumed')
    const extended = document.body.innerText.includes('Hydra CEF extended available')
    if (extended) {
      await prompt('Test the extended native CEF tools.')
      await completed('Hydra CEF extended finished')
    }
    const advanced = document.body.innerText.includes('Hydra CEF advanced available')
    if (advanced) {
      await prompt('Test the advanced native CEF tools.')
      await completed('Hydra CEF advanced finished')
    }
    const connected = document.body.innerText.includes('Hydra CEF connected available')
    if (connected) {
      await prompt('Test the connected native CEF tools.')
      await completed('Hydra CEF connected finished')
      await rpc('settings.update', { ns: 'browser-electron', patch: { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'block' } } })
      await prompt('Test blocked connected CEF uploads.')
      await completed('Hydra CEF connected blocked')
      await rpc('settings.update', { ns: 'browser-electron', patch: { browserPermissions: { browsing: 'allow', uploads: 'block', downloads: 'allow' }, downloadPolicy: 'allow', askWhereToSave: false } })
      await prompt('Test allowed connected CEF download.')
      await completed('Hydra CEF connected downloaded')
    }
    const lab = document.body.innerText.includes('Hydra CEF lab available')
    if (lab) {
      await prompt('Test the delegated native CEF Browser.')
      await completed('Hydra CEF lab finished')
    }
    const debug = document.body.innerText.includes('Hydra CEF debug available')
    const debugTools = ['browser_execute_javascript', 'browser_evaluate', 'browser_execute_page_javascript',
      'browser_cdp_command', 'browser_cdp_read_events', 'browser_evaluate']
    const debugApprovals = []
    if (debug) {
      await prompt('Test explicitly approved native CEF debug reads.')
      const keys = new Set()
      await until('explicit Browser debug approvals', async () => {
        if (document.body.innerText.includes('Hydra CEF debug approved reads finished')) {
          if (debugApprovals.length !== 6) throw Error('A Browser debug read bypassed its individual approval')
          return true
        }
        const panel = [...document.querySelectorAll('[data-approval-key]')]
          .find(element => !keys.has(element.getAttribute('data-approval-key')) && [...element.querySelectorAll('button')].some(button => !button.disabled))
        if (!panel) return false
        const key = panel.getAttribute('data-approval-key')
        const history = await rpc('session.history', { sessionId, limit: 256 })
        const asked = history.events.map(row => row.event).filter(event => event.type === 'approval/asked').at(-1)
        const index = debugApprovals.length
        if (!asked || asked.data.toolName !== debugTools[index] || debugApprovals.some(item => item.id === asked.data.id)) {
          throw Error('The Browser approval did not match the pending debug call')
        }
        const wanted = index === 5 ? ['Reject', 'Deny'] : ['Allow once']
        const answer = [...panel.querySelectorAll('button')].find(button => !button.disabled && wanted.includes(button.textContent.trim()))
        if (!answer) throw Error('The Browser debug approval controls were unavailable')
        keys.add(key)
        debugApprovals.push({ id: asked.data.id, tool: asked.data.toolName, outcome: index === 5 ? 'rejected' : 'allowed-once' })
        answer.click()
        return false
      })
    }
    const history = await rpc('session.history', { sessionId })
    const events = history.events.map(row => row.event)
    const calls = events.filter(event => event.type === 'tool/call')
    const results = events.filter(event => event.type === 'tool/result')
    const expectedCalls = 9 + (extended ? 16 : 0) + (advanced ? 17 : 0) + (connected ? 15 : 0) + (lab ? 2 : 0) + (debug ? 6 : 0)
    if (calls.length !== expectedCalls || results.length !== expectedCalls) throw Error('CEF tool history did not retain every call and result')
    const refusal = results.filter(event => event.data.message.content[0].isError === true)
    if (refusal.length !== 1 + (connected ? 1 : 0) + (debug ? 1 : 0) || !JSON.stringify(refusal).includes('user took over')) throw Error('CEF takeover or explicit denial was not retained')
    if (debug) {
      const asked = events.filter(event => event.type === 'approval/asked' && debugTools.includes(event.data.toolName))
      if (asked.length !== 6) throw Error('The Browser debug approval requests were not logged individually')
      for (const item of debugApprovals) {
        const decisions = events.filter(event => event.type === 'approval/decided' && event.data.id === item.id)
        if (decisions.length !== 1 || decisions[0].data.outcome !== item.outcome) throw Error('The explicit Browser decision did not match its logged result')
      }
    }
    if (connected) {
      const pageCalls = events.filter(event => event.type === 'browser/page-agent-request')
      if (pageCalls.length < 2) throw Error('PageAgent model planning was not retained in the owning session')
    }
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
