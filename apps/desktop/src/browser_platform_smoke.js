(async (fixture, cookiePhase, nativeHost = false, hidden = false, _workspace, isMac = false) => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') =>
    location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, check, describe = () => '') => {
    for (let attempt = 0; attempt < (nativeHost ? 480 : 160); attempt++) {
      const result = await check()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready' + describe())
  }
  let serial = 0
  const rpc = async (method, payload) => {
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        type: 'client-request', rpcId: marker + '-' + cookiePhase + '-' + (++serial), method, payload,
      }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error(method + ' ' + JSON.stringify(result.error))
    return result.value
  }
  const createSession = async () => (await rpc('session.create', { projectless: true })).sessionId
  const agentCookieSmoke = cookiePhase.startsWith('agent-cookie-')
  const recoverySmoke = cookiePhase.startsWith('agent-cookie-recover')
  const legacyProfile = '0123456789abcdef0123456789abcdef'
  const select = label => document.querySelector('button[aria-label="' + label + '"]:not(:disabled)')
  const click = async label => (await until(label, () => select(label))).click()
  const address = () => document.querySelector('input[aria-label="Browser address"]:not(:disabled)')
  const tab = title => [...document.querySelectorAll('[aria-label="Browser tabs"] button[aria-pressed]')]
    .find(node => node.title === title)
  const enter = async url => {
    const field = await until('Browser address field', address)
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, url)
    field.dispatchEvent(new Event('input', { bubbles: true }))
    await click('Open browser address')
  }
  const active = (url, title) => until(title, () =>
    address()?.value === url && tab(title)?.getAttribute('aria-pressed') === 'true')
  try {
    const api = window.hydraBrowser
    if (!api?.basicNavigation) throw new Error('the window has no native navigation bridge')
    const owner = new URL(location.href)
    if (!owner.searchParams.has(marker)) {
      let session
      if (agentCookieSmoke) {
        const writer = 'native-cookie-owner'
        const sessionId = cookiePhase === 'agent-cookie-recover-other' ? 'native-cookie-recovery-other'
          : recoverySmoke ? 'native-cookie-recovery'
          : cookiePhase === 'agent-cookie-other' ? 'native-cookie-other' : writer
        const cwd = (await rpc('host.describe', {})).cwd
        if (nativeHost) {
          session = (await rpc('session.create', { sessionId, cwd })).sessionId
        } else {
          // Both CLI conversations use the same workspace. Only the session may select the cookie profile.
          const { workspace } = await rpc('workspace.create', { path: cwd })
          if (cookiePhase !== 'agent-cookie-write') {
            const { items } = await rpc('session.list', {})
            if (!items.some(item => item.sessionId === writer && item.blank === false)) {
              throw new Error('The conversation from the Agent cookie write phase is missing')
            }
            if (cookiePhase === 'agent-cookie-other' && items.some(item => item.sessionId === sessionId)) {
              throw new Error('The isolation check requires a fresh conversation')
            }
          }
          session = (await rpc('session.create', { sessionId, workspaceId: workspace.workspaceId })).sessionId
        }
        if (session !== sessionId) throw new Error('The Host opened a different Agent cookie conversation')
        if (!nativeHost) await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
      } else {
        session = await createSession()
      }
      owner.searchParams.set('session', session)
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    const blockingDialog = () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (!dialog) return null
      const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
      const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : ''
      if (action) [...dialog.querySelectorAll('button')].find(button => !button.disabled &&
        (button.textContent.trim() === action || button.getAttribute('aria-label') === action))?.click()
      return title || 'untitled'
    }
    await until('Browser pane', () => {
      if (blockingDialog()) return false
      if (address()) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    }, () => ': ' + JSON.stringify({
      address: document.querySelector('input[aria-label="Browser address"]') ? 'disabled' : 'missing',
      dialog: document.querySelector('[role="dialog"][aria-modal="true"]')?.getAttribute('aria-label'),
      error: document.querySelector('[role="alert"]')?.textContent?.slice(0, 160),
    }))
    const snapshot = () => api.request({ kind: 'state' })
    if (!agentCookieSmoke) {
      const state = await snapshot()
      if (state.tabs.length !== 1 || state.tabs[0].id !== state.active || state.tabs[0].url !== '') {
        throw new Error('Expected one active blank tab before the first navigation')
      }
    }
    if (agentCookieSmoke) {
      const sessionId = owner.searchParams.get('session')
      // The Browser pane can mount before the selected conversation has attached its approval UI.
      const editors = () => [...document.querySelectorAll('textarea[data-quote-composer]')]
      const ownerEditor = () => editors().find(field =>
        field.dataset.quoteComposer === sessionId && field.getClientRects().length > 0)
      let blocked = false
      await until('Agent cookie owner ' + cookiePhase, () => {
        blocked = Boolean(blockingDialog())
        return !blocked && ownerEditor()?.dataset.phase === 'plain'
      }, () => ': ' + (ownerEditor()?.dataset.phase ?? 'missing') + ' ' + JSON.stringify({
        blocked, editors: editors().length, attached: editors().some(field => field.dataset.quoteComposer === sessionId),
      }))
      await api.bindSession(sessionId)
      if (nativeHost && recoverySmoke) {
        if (!api.agentProfiles || !api.selectAgentProfile) throw new Error('Native Agent login recovery is unavailable')
        const restoreButton = () => [...document.querySelectorAll('button')]
          .find(button => button.textContent.trim() === 'Restore Agent login' && !button.disabled)
        ;(await until('Restore Agent login', restoreButton)).click()
        const chooser = await until('Agent login chooser', () => {
          const form = document.querySelector('form[aria-label="Restore Agent login"]')
          const field = form?.querySelector('select:not(:disabled)')
          return field && [...field.options].some(option => option.value === legacyProfile) ? { form, field } : undefined
        })
        const option = [...chooser.field.options].find(option => option.value === legacyProfile)
        if (chooser.form.textContent.includes(legacyProfile)) throw new Error('The login chooser exposed its profile identifier')
        const apply = () => [...chooser.form.querySelectorAll('button')].find(button => button.textContent.trim() === 'Apply')
        if (cookiePhase === 'agent-cookie-recover') {
          if (chooser.field.value !== '' || option.disabled) throw new Error('The legacy login is not available to the recovery chat')
          Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(chooser.field, legacyProfile)
          chooser.field.dispatchEvent(new Event('change', { bubbles: true }))
          ;(await until('Apply restored Agent login', () => { const button = apply(); return button && !button.disabled ? button : undefined })).click()
          await until('Native Agent login claim', async () => {
            const profiles = await api.agentProfiles()
            return profiles.selected === legacyProfile && profiles.profiles.some(profile => profile.id === legacyProfile && profile.selected && profile.claimed)
          })
          await until('Committed Agent login choice', () => chooser.field.value === legacyProfile && apply()?.disabled)
        } else if (cookiePhase === 'agent-cookie-recover-read') {
          const profiles = await api.agentProfiles()
          if (profiles.selected !== legacyProfile || chooser.field.value !== legacyProfile || option.disabled || !apply()?.disabled) {
            throw new Error('The recovery chat lost its explicitly selected login after restart')
          }
        } else {
          if (chooser.field.value !== '' || !option.disabled || !option.textContent.includes('In use by another chat') || !apply()?.disabled) {
            throw new Error('A different chat could select the claimed Agent login')
          }
          let refused = false
          try { await api.selectAgentProfile(legacyProfile) } catch (error) {
            if (!String(error).includes('another chat')) throw error
            refused = true
          }
          const profiles = await api.agentProfiles()
          if (!refused || profiles.selected !== null || !profiles.profiles.some(profile => profile.id === legacyProfile && profile.claimed && !profile.selected)) {
            throw new Error('The native profile owner accepted a second chat claim')
          }
        }
        ;(await until('Close Agent login chooser', restoreButton)).click()
        await until('Agent login chooser closed', () => !document.querySelector('form[aria-label="Restore Agent login"]'))
      }
      await rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text: cookiePhase }] })
      let approvalSeen = false
      let agentTabs = 0
      await until('Agent cookie fixture result ' + cookiePhase, async () => {
        const approve = [...document.querySelectorAll('[data-approval-key] button')]
          .find(button => !button.disabled && button.textContent.trim() === 'Allow once')
        if (approve) {
          approvalSeen = true
          approve.click()
        }
        const agents = (await snapshot()).tabs.filter(tab => tab.agent)
        agentTabs = agents.length
        return agents.some(tab => tab.title === cookiePhase)
      }, () => ': ' + JSON.stringify({ approvalSeen, agentTabs, owner: Boolean(ownerEditor()) }))
      if (nativeHost) {
        await until('Committed Browser cookie observation', async () => {
          const history = await rpc('session.history', { sessionId })
          const events = history.events.map(row => row.event)
          const start = events.findLast(event => event.type === 'turn/start')
          if (start === undefined) return false
          const turn = events.filter(event => event.seq > start.seq)
          return turn.some(event => event.type === 'approval/decided' && event.data.outcome === 'allowed-once')
            && turn.some(event => event.type === 'tool/result' && event.data.message.content[0].isError === false)
            && turn.some(event => event.type === 'turn/end' && event.data.reason.kind === 'completed')
        })
      }
      finish('ok')
      return
    }
    if (cookiePhase === 'agent') {
      const sessionId = owner.searchParams.get('session')
      await api.bindSession(sessionId)
      if (!nativeHost) await rpc('session.selectModel', { sessionId, provider: 'deepseek-official', model: 'deepseek-v4-flash' })
      const prompt = text => rpc('session.prompt', { sessionId, mode: 'queue', content: [{ type: 'text', text }] })
      const completed = text => until(text, () => {
        const approve = [...document.querySelectorAll('[data-approval-key] button')]
          .find(button => button.textContent.trim() === 'Allow once')
        if (nativeHost && approve) throw new Error('Auto-Pilot prompted for a Browser action')
        approve?.click()
        return document.body.innerText.includes(text)
      })
      await prompt('Test the integrated Browser.')
      await completed('Hydra agent fixture finished')
      await until('Agent tab inside Hydra', async () => {
        return (await snapshot()).tabs.some(tab => tab.agent && tab.title === 'Agent fixture')
      })
      const button = await until('Take over', () => [...document.querySelectorAll('button')]
        .find(button => button.textContent.trim() === 'Take over'))
      button.click()
      await until('Agent tab paused', async () => (await snapshot()).tabs.some(tab => tab.agent && tab.agentPaused))
      await prompt('Test the Browser while I have control.')
      await completed('Hydra agent paused')
      const returned = await until('Return control', () => [...document.querySelectorAll('button')]
        .find(button => button.textContent.trim() === 'Return control'))
      returned.click()
      await until('Agent tab returned', async () => (await snapshot()).tabs.some(tab => tab.agent && !tab.agentPaused))
      await prompt('Test the Browser after I return control.')
      await completed('Hydra agent resumed')
      if (nativeHost) {
        await prompt('Capture the Agent viewport.')
        await completed('Hydra screenshot fixture finished')
        const history = await rpc('session.history', { sessionId })
        const events = history.events.map(row => row.event)
        if (hidden) {
          for (const name of ['browser_screenshot', 'browser_take_screenshot']) {
            const call = events.find(event => event.type === 'tool/call' && event.data.name === name)
            const result = events.find(event => event.type === 'tool/result' && event.data.message.source.callId === call?.data.callId)
            const outcome = result?.data.message.content[0]
            if (outcome?.isError !== true || outcome.content?.length !== 1
              || outcome.content[0].type !== 'text' || outcome.content[0].text !== 'Show the Agent tab before taking a screenshot') {
              throw new Error('A hidden Browser capture did not commit its exact visibility rejection')
            }
          }
          finish('ok')
          return
        }
        const call = events.find(event => event.type === 'tool/call' && event.data.name === 'browser_take_screenshot')
        const result = events.find(event => event.type === 'tool/result' && event.data.message.source.callId === call?.data.callId)
        const outcome = result?.data.message.content[0]
        const image = outcome?.content[1]?.attachment
        if (outcome?.isError !== false || outcome.content[1]?.type !== 'image' || image?.mediaType !== 'image/png'
          || !/^sha256:[0-9a-f]{64}$/u.test(image.attachmentId) || !(image.width > 0 && image.height > 0)) {
          throw new Error('Browser screenshot image was not committed to the tool result')
        }
        const stored = await rpc('session.attachment', { sessionId, attachmentId: image.attachmentId })
        if (stored.attachment.attachmentId !== image.attachmentId || !stored.data.startsWith('iVBORw0KGgo')) {
          throw new Error('Browser screenshot image could not be reloaded from the session')
        }
      }
      finish('ok')
      return
    }
    const first = new URL('first', fixture).href
    const second = new URL('second', fixture).href
    if (cookiePhase === 'read') {
      const persisted = new URL(first)
      persisted.searchParams.set('cookie', 'read')
      await enter(persisted.href)
      await active(persisted.href, 'Hydra fixture cookie persisted')
      finish('ok')
      return
    }
    const addressWithoutScheme = new URL(first)
    await enter(addressWithoutScheme.host + addressWithoutScheme.pathname)
    await active(first, 'Hydra fixture first')
    const firstTab = (await snapshot()).active
    await enter(second)
    await active(second, 'Hydra fixture second')
    await click('Browser back')
    await active(first, 'Hydra fixture first')
    await click('Browser forward')
    await active(second, 'Hydra fixture second')
    await click('New browser tab')
    await until('new browser tab', async () => {
      const state = await snapshot()
      return state.tabs.length === 2 && state.active !== firstTab
    })
    await enter(first)
    await active(first, 'Hydra fixture first')
    ;(await until('first tab with history', () => tab('Hydra fixture second'))).click()
    await active(second, 'Hydra fixture second')

    const viewport = () => {
      const node = [...document.querySelectorAll('[aria-label="Browser page"]')]
        .find(element => element.isConnected && element.getClientRects().length > 0)
      if (!node) return undefined
      const { x, y, width, height } = node.getBoundingClientRect()
      return { node, rect: { x, y, width, height } }
    }
    let placementProbe
    await until('native viewport placement', async () => {
      await new Promise(resolve => requestAnimationFrame(resolve))
      // Provider setup may open Settings after the address field becomes usable.
      const dialog = blockingDialog()
      if (dialog) {
        placementProbe = { dialog }
        return false
      }
      const before = viewport()
      const { placement } = await snapshot()
      const after = viewport()
      const rect = after?.rect
      placementProbe = { placement, before: before?.rect, after: rect,
        sameViewport: before?.node === after?.node, devicePixelRatio, innerWidth, innerHeight }
      return before && after && before.node === after.node
        && ['x', 'y', 'width', 'height'].every(key => before.rect[key] === rect[key])
        && placement && placement.width > 0 && placement.height > 0
        && Math.abs(placement.x - rect.x) <= 2 && Math.abs(placement.y - rect.y) <= 2
        && Math.abs(placement.width - rect.width) <= 2 && Math.abs(placement.height - rect.height) <= 2
    }, () => ': ' + JSON.stringify(placementProbe))
    const overlay = document.createElement('div')
    overlay.setAttribute('role', 'dialog')
    overlay.setAttribute('aria-modal', 'true')
    document.body.append(overlay)
    await until('child hidden for shell dialog', async () => (await snapshot()).placement === null)
    overlay.remove()
    await until('child visible again', async () => !blockingDialog() && (await snapshot()).placement)

    await enter(owner.origin)
    await until('typed Host address rejected', () => [...document.querySelectorAll('[role="alert"]')]
      .some(node => node.textContent.includes('address cannot be opened')))
    const probe = new URL(first)
    probe.searchParams.set('attemptHostPort', owner.port)
    if (cookiePhase === 'write') {
      probe.searchParams.set('resource', '1')
      await enter(probe.href)
      await active(probe.href, 'Hydra fixture resource')
      await until('website request to Host rejected', async () =>
        (await snapshot()).tabs.find(entry => entry.id === firstTab)?.blockedHostRequest)
      probe.searchParams.delete('resource')
    }
    await enter(probe.href)
    await until('website-initiated Host navigation rejected', async () => {
      const state = await snapshot()
      const page = state.tabs.find(entry => entry.id === firstTab)
      return page?.blockedHost && page?.url === probe.href && page.title === 'Hydra fixture probe'
    })
    await click('Close browser tab Hydra fixture first')
    if ((await snapshot()).tabs.length !== 1) throw new Error('the closed Browser tab survived')

    const channel = isMac ? null : new BroadcastChannel('hydra-browser-smoke-popout')
    let popout
    const receivePopout = event => { popout = isMac ? event.detail : event.data }
    try {
      if (isMac) window.addEventListener('hydra-browser-smoke-popout', receivePopout, { once: true })
      else channel.addEventListener('message', receivePopout, { once: true })
      await window.hydraOpenSessionWindow(await createSession())
      await until('pop-out Browser tab', () => popout)
      if (!popout.tab || popout.tab === firstTab) throw new Error(popout.error ?? 'the pop-out reused a main-window tab')
    } finally {
      if (isMac) window.removeEventListener('hydra-browser-smoke-popout', receivePopout)
      else channel.close()
    }
    if (cookiePhase === 'write') {
      const persisted = new URL(first)
      persisted.searchParams.set('cookie', 'write')
      await enter(persisted.href)
      await active(persisted.href, 'Hydra fixture first')
    }
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
