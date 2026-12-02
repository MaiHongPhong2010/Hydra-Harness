(async fixture => {
  const marker = 'browser-platform-smoke'
  const finish = (outcome, detail = '') =>
    location.replace('/?' + new URLSearchParams({ [marker]: outcome, detail }))
  const until = async (label, check) => {
    for (let attempt = 0; attempt < 160; attempt++) {
      const result = await check()
      if (result) return result
      await new Promise(resolve => setTimeout(resolve, 50))
    }
    throw new Error(label + ' did not become ready')
  }
  const createSession = async () => {
    const method = 'session.create'
    const response = await fetch('/api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({
        type: 'client-request', rpcId: marker, method, payload: { projectless: true },
      }),
    })
    const { result } = await response.json()
    if (!response.ok || !result.ok) throw new Error('fixture session creation failed')
    return result.value.sessionId
  }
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
      owner.searchParams.set('session', await createSession())
      owner.searchParams.set(marker, 'fixture')
      location.replace(owner)
      return
    }
    await until('Browser pane', () => {
      const dialog = [...document.querySelectorAll('[role="dialog"][aria-modal="true"]')].at(-1)
      if (dialog) {
        const title = dialog.getAttribute('aria-label') ?? document.getElementById(dialog.getAttribute('aria-labelledby'))?.textContent
        const action = title === 'Internal Testing Notice' ? 'Continue' : title === 'Settings' ? 'Close' : ''
        if (action) [...dialog.querySelectorAll('button')].find(button => button.textContent.trim() === action)?.click()
        return false
      }
      if (address()) return true
      window.dispatchEvent(new CustomEvent('hydra:open-desktop-panel', { detail: 'browser' }))
      return false
    })
    const snapshot = () => api.request({ kind: 'state' })
    const first = new URL('first', fixture).href
    const second = new URL('second', fixture).href
    await enter(first)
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

    const viewport = document.querySelector('[aria-label="Browser page"]')
    await until('native viewport placement', async () => {
      const { placement } = await snapshot()
      const rect = viewport?.getBoundingClientRect()
      return placement && rect && placement.width > 0 && placement.height > 0
        && Math.abs(placement.x - rect.x) <= 2 && Math.abs(placement.y - rect.y) <= 2
        && Math.abs(placement.width - rect.width) <= 2 && Math.abs(placement.height - rect.height) <= 2
    })
    const overlay = document.createElement('div')
    overlay.setAttribute('role', 'dialog')
    overlay.setAttribute('aria-modal', 'true')
    document.body.append(overlay)
    await until('child hidden for shell dialog', async () => (await snapshot()).placement === null)
    overlay.remove()
    await until('child visible again', async () => (await snapshot()).placement)

    await enter(owner.origin)
    await until('typed Host address rejected', () => [...document.querySelectorAll('[role="alert"]')]
      .some(node => node.textContent.includes('address cannot be opened')))
    const probe = new URL(first)
    probe.searchParams.set('attemptHostPort', owner.port)
    await enter(probe.href)
    await until('website-initiated Host navigation rejected', async () => {
      const state = await snapshot()
      const page = state.tabs.find(entry => entry.id === firstTab)
      return page?.blockedHost && page?.url === probe.href && page.title === 'Hydra fixture probe'
    })
    await click('Close browser tab Hydra fixture first')
    if ((await snapshot()).tabs.length !== 1) throw new Error('the closed Browser tab survived')

    const channel = new BroadcastChannel('hydra-browser-smoke-popout')
    try {
      let popout
      channel.addEventListener('message', event => { popout = event.data }, { once: true })
      await window.hydraOpenSessionWindow(await createSession())
      await until('pop-out Browser tab', () => popout)
      if (!popout.tab || popout.tab === firstTab) throw new Error(popout.error ?? 'the pop-out reused a main-window tab')
    } finally {
      channel.close()
    }
    finish('ok')
  } catch (error) {
    finish('error', String(error.message ?? error))
  }
})
